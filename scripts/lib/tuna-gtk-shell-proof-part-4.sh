# Sourced by tuna-gtk-shell-proof, in place, as part 4 of 4 of the
# full proof: from the polkit agent, power and end-session dialogs through
# lock, notifications on the lock screen and IME to the session's end.
# Not a standalone script: it runs in the parent script's shell, with
# its variables, functions and traps. `--shard N` sources part N alone
# (after shard_enter_N); the full run sources all four in order.
# GNOME Shell as the polkit agent: polkit (the Authority stub, back on
# the bus) asks the agent to authenticate; a wrong password says so and
# asks again, the right one authorizes.
end=$(($(date +%s) + 15))
until [ -s "$TUNA_STUB_POLKIT_LOG" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
[ -s "$TUNA_STUB_POLKIT_LOG" ] || fail G-POLKIT "the shell never registered a polkit agent"
polkit_focus_log_start=$(($(wc -l < "$LOG") + 1))
read -r agent_name agent_path <"$TUNA_STUB_POLKIT_LOG"
gdbus call --system --dest "$agent_name" --object-path "$agent_path" \
    --method org.freedesktop.PolicyKit1.AuthenticationAgent.BeginAuthentication \
    org.tuna.proof "Authentication is required to run the Tuna Desktop proof." "" "{}" cookie-1 \
    "[('unix-user', {'uid': <uint32 $(id -u)>})]" >"$ARTIFACTS/polkit-reply" 2>&1 &
end=$(($(date +%s) + 15))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-polkit.json" 5 >/dev/null 2>&1 &&
    showing "$ARTIFACTS/a11y-polkit.json" "Authenticate" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.5; done
showing "$ARTIFACTS/a11y-polkit.json" "Authenticate" || fail G-POLKIT "no Authentication Required dialog"
sleep 1
scrot "$ARTIFACTS/24g-polkit.png" >/dev/null
xdotool type --delay 30 "not-it"
xdotool key Return
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-polkit-failed.json" 20 ||
    fail G-POLKIT "accessibility dump failed"
showing "$ARTIFACTS/a11y-polkit-failed.json" "Sorry, that didn’t work. Please try again." ||
    fail G-POLKIT "a wrong password did not say so"
xdotool type --delay 30 "tuna-proof"
xdotool key Return
end=$(($(date +%s) + 10))
until grep -q "^()" "$ARTIFACTS/polkit-reply" 2>/dev/null || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
grep -q "^()" "$ARTIFACTS/polkit-reply" ||
    fail G-POLKIT "the right password did not authorize: $(cat "$ARTIFACTS/polkit-reply")"
pass G-POLKIT "polkit's request shows GNOME's dialog; a wrong password is refused, the right one authorizes"
sleep 2
sed -n "${polkit_focus_log_start},\$p" "$LOG" > "$ARTIFACTS/polkit-focus.log"
if grep -q 'GtkText - did not receive a focus-out event' "$ARTIFACTS/polkit-focus.log"; then
    fail G-POLKIT-FOCUS "authentication entry lost focus without clearing its cursor blink callback"
fi
pass G-POLKIT-FOCUS "polkit rejection and acceptance leave no GtkText focus-out warning"

# Another app's mount prompts (#361): one client asks over
# org.gtk.MountOperationHandler as GtkMountOperation does, keeping its
# connection, since prompts belong to the sender.
MOUNT_REQUESTS="$ARTIFACTS/mount-requests"
MOUNT_REPLIES="$ARTIFACTS/mount-replies"
: >"$MOUNT_REQUESTS"
"$PY" "$ROOT/scripts/lib/tuna-mount-handler-client.py" "$MOUNT_REQUESTS" "$MOUNT_REPLIES" \
    >"$ARTIFACTS/mount-client.log" 2>&1 &
mount_client=$!
MOUNT_PIDS="$mount_client"
# Two busy processes, each marked as GLib marks an app it launches.
for mount_app in alpha beta; do
    sh -c 'export GIO_LAUNCHED_DESKTOP_FILE="$1" GIO_LAUNCHED_DESKTOP_FILE_PID=$$; exec sleep 600' sh \
        "$XDG_DATA_HOME/applications/tuna-test-$mount_app.desktop" &
    MOUNT_PIDS="$MOUNT_PIDS $!"
done
read -r _ mount_alpha mount_beta <<EOF
$MOUNT_PIDS
EOF
# TAG METHOD ARGUMENTS (JSON): the reply is logged as "TAG CODE DETAILS".
mount_ask() { printf '%s\t%s\t%s\n' "$1" "$2" "$3" >>"$MOUNT_REQUESTS"; }
mount_fail() {
    scrot -o "$ARTIFACTS/24h-mount-fail.png" >/dev/null || true
    cat "$ARTIFACTS/mount-client.log" "$MOUNT_REPLIES" >&2 || true
    fail G-MOUNT-HANDLER "$1"
}
mount_replied() {
    mount_end=$(($(date +%s) + 10))
    until grep -qxF -- "$1" "$MOUNT_REPLIES" 2>/dev/null; do
        [ "$(date +%s)" -lt "$mount_end" ] || return 1
        sleep 0.2
    done
}
# The tree $1.json holds a showing node named $2 and, given $3, none named $3.
mount_shows() {
    a11y_until "$ARTIFACTS/a11y-mount-$1.json" \
        "any(.[]; .showing and .name == \"$2\") and (any(.[]; .showing and .name == \"${3:-no such node}\") | not)" 15
}
# Apps are given names of the shell to talk to, and a bus name reaches every
# object on its connection: the prompts must not be behind those.
for mount_name in org.gnome.Shell org.gnome.ScreenSaver org.freedesktop.Notifications; do
    if gdbus call --session --timeout 5 --dest "$mount_name" --object-path /org/gtk/MountOperationHandler \
        --method org.Gtk.MountOperationHandler.Close >"$ARTIFACTS/mount-$mount_name.log" 2>&1; then
        mount_fail "$mount_name reaches the mount prompts"
    fi
    grep -q "UnknownMethod\|UnknownObject\|No such\|doesn.t exist" "$ARTIFACTS/mount-$mount_name.log" ||
        mount_fail "$mount_name did not answer: $(cat "$ARTIFACTS/mount-$mount_name.log")"
done
mount_layers() { cstate "([.layers[] | select(.namespace == \"tuna-mount-operation\")] | length) == $1" "$1 mount prompts" 10; }
mount_ask busy ShowProcesses "[\"op\", \"Volume is busy\\nTwo processes\", \"\", [$mount_alpha, $mount_client], [\"Cancel\", \"Unmount Anyway\"]]"
mount_shows busy "Tuna Desktop Test alpha" "Tuna Desktop Test beta" ||
    mount_fail "the busy-volume prompt does not name the app holding the volume"
showing "$ARTIFACTS/a11y-mount-busy.json" "Volume is busy" || mount_fail "the busy-volume prompt has no title"
scrot -o "$ARTIFACTS/24h-mount-busy.png" >/dev/null
mount_ask update ShowProcesses "[\"op\", \"Volume is still busy\", \"\", [$mount_beta], [\"Cancel\", \"Unmount Anyway\"]]"
mount_shows update "Tuna Desktop Test beta" "Tuna Desktop Test alpha" ||
    mount_fail "asking again did not update the listed apps"
mount_replied "busy 2 {}" || mount_fail "the updated call was not answered unhandled"
mount_layers 1 || mount_fail "asking again opened a second prompt"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-mount-choice.json" 20 \
    --press "Unmount Anyway" || mount_fail "could not press Unmount Anyway"
mount_replied 'update 0 {"choice": 1}' || mount_fail "the choice did not reach the caller"
mount_layers 0 || mount_fail "the answered prompt stayed up"
mount_ask wrong AskPassword '["op", "Authentication Required\nUnlock “STICK”", "", "", "", 1]'
mount_shows password "Unlock" || mount_fail "no passphrase prompt"
sleep 0.5
xdotool type --delay 30 "not-it"
xdotool key Return
mount_replied 'wrong 0 {"hidden_volume": false, "password": "not-it", "password_save": 0, "pim": 0, "system_volume": false}' ||
    mount_fail "the passphrase did not reach the caller"
mount_ask right AskPassword '["op", "Authentication Required\nUnlock “STICK”", "", "", "", 1]'
mount_shows reask "Sorry, that didn’t work. Please try again." || mount_fail "a second ask did not say so"
mount_layers 1 || mount_fail "the second ask opened a second prompt"
xdotool type --delay 30 "tuna-proof"
xdotool key Return
mount_replied 'right 0 {"hidden_volume": false, "password": "tuna-proof", "password_save": 0, "pim": 0, "system_volume": false}' ||
    mount_fail "the second passphrase did not reach the caller"
mount_ask unlocked Close '[]'
mount_layers 0 || mount_fail "Close left the passphrase prompt up"
mount_ask escaped AskQuestion '["op", "Mount anyway?", "", ["Cancel", "Mount"]]'
mount_shows question "Mount anyway?" || mount_fail "no question prompt"
sleep 0.5
xdotool key Escape
mount_replied "escaped 1 {}" || mount_fail "Escape did not abort the question"
mount_layers 0 || mount_fail "the escaped question stayed up"
mount_ask closed ShowProcesses "[\"op\", \"Volume is busy\", \"\", [$mount_alpha], [\"Cancel\"]]"
mount_layers 1 || mount_fail "no busy-volume prompt to close"
mount_ask close Close '[]'
mount_replied "closed 2 {}" || mount_fail "the call Close ended was not answered unhandled"
mount_layers 0 || mount_fail "Close left the busy-volume prompt up"
for mount_pid in $MOUNT_PIDS; do
    kill "$mount_pid" 2>/dev/null || true
    wait "$mount_pid" 2>/dev/null || true
done
MOUNT_PIDS=""
pass G-MOUNT-HANDLER "another app's mount prompts, which no other name of the shell reaches: the busy apps by name, updated in the same dialog with the earlier call unhandled, a choice, a passphrase asked again, Escape aborting and Close unhandled"

# Modal dialogs and their lightbox (#501): ModalFade fades the window
# (vignette lightbox + modal card) 0->0.75->1.0 in and 1.0->0.25->0 out
# over 100 ms ease-out-quad, sampled here on the frozen proof clock and
# in rendered desktop corner pixels.
sleep 0.3
scrot -o "$ARTIFACTS/modal-before.png" >/dev/null
modal_bg_px="$(px "$ARTIFACTS/modal-before.png" 20 48)"
modal_mark=$(($(wc -l < "$LOG") + 1))
anim_clock 0
cstate '.animation_clock_manual' "modal frozen clock" ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "the clock did not freeze"; }
gdbus call --system --dest "$agent_name" --object-path "$agent_path" \
    --method org.freedesktop.PolicyKit1.AuthenticationAgent.BeginAuthentication \
    org.tuna.proof "Authentication is required to inspect modal lightbox timing." "" "{}" cookie-modal-clock \
    "[('unix-user', {'uid': <uint32 $(id -u)>})]" >"$ARTIFACTS/polkit-modal-clock-reply" 2>&1 &
MODAL_POLKIT_PID=$!
wait_log "$modal_mark" '^tuna-shell-gtk: transient modal frame opacity=0\.0000$' 10 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "modal + lightbox did not start transparent at 0 ms"; }
sleep 0.15
scrot -o "$ARTIFACTS/modal-in-0ms.png" >/dev/null
anim_clock 50
wait_log "$modal_mark" '^tuna-shell-gtk: transient modal frame opacity=0\.7500$' 5 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "modal + lightbox were not 0.75 opaque 50 ms in (100 ms ease-out-quad)"; }
sleep 0.15
scrot -o "$ARTIFACTS/modal-in-50ms.png" >/dev/null
anim_clock 100
wait_log "$modal_mark" '^tuna-shell-gtk: transient modal settled after 100 ms of 100 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "modal + lightbox did not settle at 100 ms"; }
wait_log "$modal_mark" '^tuna-shell-gtk: transient modal frame opacity=1\.0000$' 5 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "modal + lightbox did not reach full opacity"; }
sleep 0.15
scrot -o "$ARTIFACTS/modal-in-100ms.png" >/dev/null
modal_p0="$(px "$ARTIFACTS/modal-in-0ms.png" 20 48)"
modal_p50="$(px "$ARTIFACTS/modal-in-50ms.png" 20 48)"
modal_p100="$(px "$ARTIFACTS/modal-in-100ms.png" 20 48)"
"$PY" - "$modal_bg_px" "$modal_p0" "$modal_p50" "$modal_p100" <<'PYMODAL' || { real_clock; fail G-TRANSIENT-MODAL-CLOCK "lightbox pixels did not follow 0->0.75->1.0 fade (bg=$modal_bg_px 0ms=$modal_p0 50ms=$modal_p50 100ms=$modal_p100)"; }
import sys
bg, p0, p50, p100 = [[int(x) for x in arg.split()] for arg in sys.argv[1:5]]
assert all(abs(a - b) <= 2 for a, b in zip(bg, p0)), (bg, p0)
drop = sum(bg) - sum(p100)
assert drop >= 30, (bg, p100)
ratio = (sum(bg) - sum(p50)) / drop
assert 0.55 <= ratio <= 0.90, (bg, p50, p100, ratio)
PYMODAL
modal_hide_mark=$(($(wc -l < "$LOG") + 1))
xdotool key Escape
wait_log "$modal_hide_mark" '^tuna-shell-gtk: transient modal frame opacity=1\.0000$' 5 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "modal hide did not start opaque"; }
anim_clock 150
wait_log "$modal_hide_mark" '^tuna-shell-gtk: transient modal frame opacity=0\.2500$' 5 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "modal + lightbox were not 0.25 opaque 50 ms into hide"; }
anim_clock 200
wait_log "$modal_hide_mark" '^tuna-shell-gtk: transient modal settled after 100 ms of 100 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "modal hide did not settle at 100 ms"; }
wait "$MODAL_POLKIT_PID" 2>/dev/null || true
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-modal-closed.json" 10 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "accessibility dump failed after modal hide"; }
hidden "$ARTIFACTS/a11y-modal-closed.json" "Authenticate" ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "modal remained visible after hide"; }
# Reduced Motion keeps the 100 ms fade.
tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
real_clock || fail G-TRANSIENT-MODAL-CLOCK "could not resume real clock"
cstate '.motion_policy == "fade-only"' "reduced modal policy" 5 ||
    fail G-TRANSIENT-MODAL-CLOCK "reduced motion did not reach compositor"
anim_clock 0
modal_red_mark=$(($(wc -l < "$LOG") + 1))
gdbus call --system --dest "$agent_name" --object-path "$agent_path" \
    --method org.freedesktop.PolicyKit1.AuthenticationAgent.BeginAuthentication \
    org.tuna.proof "Authentication is required under reduced motion." "" "{}" cookie-modal-reduced \
    "[('unix-user', {'uid': <uint32 $(id -u)>})]" >"$ARTIFACTS/polkit-modal-red-reply" 2>&1 &
MODAL_POLKIT_PID=$!
wait_log "$modal_red_mark" '^tuna-shell-gtk: transient modal frame opacity=0\.0000$' 10 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "reduced motion dropped modal fade start"; }
anim_clock 50
wait_log "$modal_red_mark" '^tuna-shell-gtk: transient modal frame opacity=0\.7500$' 5 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "reduced motion modal was not 0.75 at 50 ms"; }
anim_clock 100
wait_log "$modal_red_mark" '^tuna-shell-gtk: transient modal settled after 100 ms of 100 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MODAL-CLOCK "reduced motion modal did not settle at 100 ms"; }
xdotool key Escape
anim_clock 200
wait "$MODAL_POLKIT_PID" 2>/dev/null || true
tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
real_clock || fail G-TRANSIENT-MODAL-CLOCK "could not resume real clock"
cstate '.motion_policy == "full"' "full modal policy" 5 ||
    fail G-TRANSIENT-MODAL-CLOCK "full motion policy did not return"
# Animations off shows and hides the modal + lightbox at once.
tuna_gsettings_set org.gnome.desktop.interface enable-animations false
cstate '.motion_policy == "off"' "off modal policy" 5 ||
    fail G-TRANSIENT-MODAL-CLOCK "animations-off policy did not apply"
modal_off_mark=$(($(wc -l < "$LOG") + 1))
gdbus call --system --dest "$agent_name" --object-path "$agent_path" \
    --method org.freedesktop.PolicyKit1.AuthenticationAgent.BeginAuthentication \
    org.tuna.proof "Authentication is required with animations off." "" "{}" cookie-modal-off \
    "[('unix-user', {'uid': <uint32 $(id -u)>})]" >"$ARTIFACTS/polkit-modal-off-reply" 2>&1 &
MODAL_POLKIT_PID=$!
wait_log "$modal_off_mark" '^tuna-shell-gtk: transient modal instant$' 10 ||
    fail G-TRANSIENT-MODAL-CLOCK "modal did not open instant with animations off"
if sed -n "${modal_off_mark},\$p" "$LOG" | grep -q '^tuna-shell-gtk: transient modal settled'; then
    fail G-TRANSIENT-MODAL-CLOCK "modal played an animation with animations off"
fi
end=$(($(date +%s) + 10))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-modal-off.json" 5 >/dev/null 2>&1 &&
    showing "$ARTIFACTS/a11y-modal-off.json" "Authenticate" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
showing "$ARTIFACTS/a11y-modal-off.json" "Authenticate" ||
    fail G-TRANSIENT-MODAL-CLOCK "modal did not show with animations off"
xdotool key Escape
wait "$MODAL_POLKIT_PID" 2>/dev/null || true
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.motion_policy == "full"' "restored full modal policy" 5 ||
    fail G-TRANSIENT-MODAL-CLOCK "full motion policy did not return"
pass G-TRANSIENT-MODAL-CLOCK "modal dialogs and their lightbox fade 0->0.75->1.0 in and 1.0->0.25->0 out over 100 ms ease-out-quad (pixels + frozen clock), keep the fade under Reduced Motion, and appear/hide at once with animations off"

# Message list (#501): adding and removing items zoom over 100 ms
# ease-out-quad and notification groups expand/collapse over 200 ms
# ease-out-quad on the proof clock.
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-init.json" 20 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "calendar dump failed"; }
if ! showing "$ARTIFACTS/a11y-msg-init.json" "No Notifications"; then
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-clear.json" 20 --press "Clear all notifications" ||
        { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "could not clear initial notifications"; }
fi
msg_mark=$(($(wc -l < "$LOG") + 1))
anim_clock 0
cstate '.animation_clock_manual' "message frozen clock" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "clock did not freeze"; }
notify "Message Clock 1" "Zoom in on open empty list" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "Notify 1 failed"; }
wait_log "$msg_mark" '^tuna-shell-gtk: transient message frame opacity=1\.0000 dy=0\.00 scale=0\.0000 extent=0\.0000$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "new list item did not start at 0"; }
anim_clock 50
wait_log "$msg_mark" '^tuna-shell-gtk: transient message frame opacity=1\.0000 dy=0\.00 scale=0\.7500 extent=0\.7500$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "new list item was not 0.75 at 50 ms (100 ms ease-out-quad)"; }
anim_clock 100
wait_log "$msg_mark" '^tuna-shell-gtk: transient message settled after 100 ms of 100 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "new list item did not settle at 100 ms"; }
notify "Message Clock 2" "Forms a group" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "Notify 2 failed"; }
end=$(($(date +%s) + 10))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-group.json" 5 >/dev/null 2>&1 &&
    jq -e 'any(.[]; .name == "Tuna Desktop Proof" and (.role == "push button" or .role == "button") and .showing)' "$ARTIFACTS/a11y-msg-group.json" >/dev/null ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
jq -e 'any(.[]; .name == "Tuna Desktop Proof" and (.role == "push button" or .role == "button") and .showing)' "$ARTIFACTS/a11y-msg-group.json" >/dev/null ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "second notification did not form a collapsed group"; }
anim_clock 200
grp_mark=$(($(wc -l < "$LOG") + 1))
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-group-open.json" 20 --press "Tuna Desktop Proof" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "could not expand group"; }
wait_log "$grp_mark" '^tuna-shell-gtk: transient message-group frame height=' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "group expansion did not start"; }
anim_clock 300
sleep 0.15
anim_clock 400
wait_log "$grp_mark" '^tuna-shell-gtk: transient message-group settled after 200 ms of 200 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "group expansion did not settle at 200 ms"; }
sed -n "${grp_mark},\$p" "$LOG" > "$ARTIFACTS/message-group-clock.log"
"$PY" - "$ARTIFACTS/message-group-clock.log" <<'PYGRP' || { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "group expansion did not ease 0->75%->100% over 200 ms"; }
import re, sys
frames = [
    tuple(int(x) for x in m.groups())
    for line in open(sys.argv[1])
    if (m := re.search(r"transient message-group frame height=(\d+) from=(\d+) to=(\d+)", line))
]
assert frames, "no message-group frames"
_, f0, t0 = frames[0]
assert t0 > f0, (f0, t0)
mid = round(f0 + 0.75 * (t0 - f0))
assert any(abs(h - mid) <= 1 for h, _, _ in frames), (frames, mid)
assert frames[-1][0] == t0, frames
PYGRP
grp_collapse_mark=$(($(wc -l < "$LOG") + 1))
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-group-collapse.json" 20 --press "Collapse" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "could not collapse group"; }
anim_clock 500
sleep 0.15
anim_clock 600
wait_log "$grp_collapse_mark" '^tuna-shell-gtk: transient message-group settled after 200 ms of 200 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "group collapse did not settle at 200 ms"; }
close_mark=$(($(wc -l < "$LOG") + 1))
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-close.json" 20 --press "Close" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "could not close collapsed group"; }
wait_log "$close_mark" '^tuna-shell-gtk: transient message frame opacity=1\.0000 dy=0\.00 scale=1\.0000 extent=1\.0000$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "closing item did not start at 1.0"; }
anim_clock 650
wait_log "$close_mark" '^tuna-shell-gtk: transient message frame opacity=1\.0000 dy=0\.00 scale=0\.2500 extent=0\.2500$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "closing item was not 0.25 at 50 ms"; }
anim_clock 700
wait_log "$close_mark" '^tuna-shell-gtk: transient message settled after 100 ms of 100 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "closing item did not settle at 100 ms"; }
end=$(($(date +%s) + 5))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-empty.json" 5 >/dev/null 2>&1 &&
    showing "$ARTIFACTS/a11y-msg-empty.json" "No Notifications" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.1; done
showing "$ARTIFACTS/a11y-msg-empty.json" "No Notifications" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "list did not empty after close zoom-out"; }
# The only card of a group is drawn at the product of the card's and the
# group's zooms (s squared) while its layout follows s.
lone_mark=$(($(wc -l < "$LOG") + 1))
notify "Message Clock 3" "A lone card" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "Notify 3 failed"; }
wait_log "$lone_mark" '^tuna-shell-gtk: transient message frame opacity=1\.0000 dy=0\.00 scale=0\.0000 extent=0\.0000$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "lone card did not start at 0"; }
anim_clock 800
wait_log "$lone_mark" '^tuna-shell-gtk: transient message settled after 100 ms of 100 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "lone card did not settle at 100 ms"; }
lone_close_mark=$(($(wc -l < "$LOG") + 1))
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-lone-close.json" 20 --press "Close" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "could not close lone card"; }
wait_log "$lone_close_mark" '^tuna-shell-gtk: transient message frame opacity=1\.0000 dy=0\.00 scale=1\.0000 extent=1\.0000$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "closing lone card did not start at 1.0"; }
anim_clock 850
wait_log "$lone_close_mark" '^tuna-shell-gtk: transient message frame opacity=1\.0000 dy=0\.00 scale=0\.0625 extent=0\.2500$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "closing lone card was not scale 0.0625, extent 0.25 at 50 ms"; }
anim_clock 900
wait_log "$lone_close_mark" '^tuna-shell-gtk: transient message settled after 100 ms of 100 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "closing lone card did not settle at 100 ms"; }
end=$(($(date +%s) + 5))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-lone-empty.json" 5 >/dev/null 2>&1 &&
    showing "$ARTIFACTS/a11y-msg-lone-empty.json" "No Notifications" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.1; done
showing "$ARTIFACTS/a11y-msg-lone-empty.json" "No Notifications" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "list did not empty after closing the lone card"; }
# A card expands in the running shell (#501), on the real clock and before
# Reduced Motion, which would land it at once; G-TRANSIENT-SETTLE below
# requires its 200 ms to have played.
real_clock || fail G-TRANSIENT-MESSAGE-CLOCK "could not resume real clock"
card_mark=$(($(wc -l < "$LOG") + 1))
notify "Card Expand" "$(printf 'A body that runs on past one line. %.0s' 1 2 3 4 5 6 7 8)" ||
    fail G-TRANSIENT-SETTLE "Notify for the card expand failed"
wait_log "$card_mark" '^tuna-shell-gtk: transient message settled after [0-9]* ms of 100 ms$' 5 ||
    fail G-TRANSIENT-SETTLE "the card to expand did not arrive"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-expand.json" 20 --press "Expand" ||
    fail G-TRANSIENT-SETTLE "could not expand the notification card"
wait_log "$card_mark" '^tuna-shell-gtk: transient card-expand settled after [0-9]* ms of 200 ms$' 5 ||
    fail G-TRANSIENT-SETTLE "the card did not expand over 200 ms"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-expand-clear.json" 20 --press "Clear all notifications" ||
    fail G-TRANSIENT-SETTLE "could not clear the expanded card"
end=$(($(date +%s) + 5))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-expand-empty.json" 5 >/dev/null 2>&1 &&
    showing "$ARTIFACTS/a11y-msg-expand-empty.json" "No Notifications" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.1; done
showing "$ARTIFACTS/a11y-msg-expand-empty.json" "No Notifications" ||
    fail G-TRANSIENT-SETTLE "list did not empty after the card expand"
# Reduced Motion drops the item zoom (GNOME fades no item) and group height motion.
tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
cstate '.motion_policy == "fade-only"' "reduced message policy" 5 ||
    fail G-TRANSIENT-MESSAGE-CLOCK "reduced motion did not apply"
anim_clock 0
msg_red_mark=$(($(wc -l < "$LOG") + 1))
notify "Message Reduced 1" "Fade only" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "Notify reduced 1 failed"; }
wait_log "$msg_red_mark" '^tuna-shell-gtk: transient message frame opacity=1\.0000 dy=0\.00 scale=1\.0000 extent=1\.0000$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "reduced motion did not show the item whole, without zoom"; }
anim_clock 100
wait_log "$msg_red_mark" '^tuna-shell-gtk: transient message settled after 100 ms of 100 ms$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "reduced motion item did not settle"; }
notify "Message Reduced 2" "Group snap" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "Notify reduced 2 failed"; }
end=$(($(date +%s) + 10))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-group-red.json" 5 >/dev/null 2>&1 &&
    jq -e 'any(.[]; .name == "Tuna Desktop Proof" and (.role == "push button" or .role == "button") and .showing)' "$ARTIFACTS/a11y-msg-group-red.json" >/dev/null ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
grp_red_mark=$(($(wc -l < "$LOG") + 1))
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-group-red-open.json" 20 --press "Tuna Desktop Proof" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "could not expand reduced-motion group"; }
wait_log "$grp_red_mark" '^tuna-shell-gtk: transient message-group instant$' 5 ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "reduced motion did not snap group expansion"; }
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-red-clear.json" 20 --press "Clear all notifications" ||
    { real_clock; fail G-TRANSIENT-MESSAGE-CLOCK "could not clear reduced notifications"; }
tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
real_clock || fail G-TRANSIENT-MESSAGE-CLOCK "could not resume real clock"
cstate '.motion_policy == "full"' "full message policy" 5 ||
    fail G-TRANSIENT-MESSAGE-CLOCK "full policy did not return"
# Animations off snaps message addition at once.
tuna_gsettings_set org.gnome.desktop.interface enable-animations false
cstate '.motion_policy == "off"' "off message policy" 5 ||
    fail G-TRANSIENT-MESSAGE-CLOCK "animations-off policy did not apply"
msg_off_mark=$(($(wc -l < "$LOG") + 1))
notify "Message Off" "Instant" || fail G-TRANSIENT-MESSAGE-CLOCK "Notify off failed"
wait_log "$msg_off_mark" '^tuna-shell-gtk: transient message instant$' 5 ||
    fail G-TRANSIENT-MESSAGE-CLOCK "animations off did not snap message add"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-msg-off-clear.json" 20 --press "Clear all notifications" ||
    fail G-TRANSIENT-MESSAGE-CLOCK "could not clear off notifications"
xdotool key Escape
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.motion_policy == "full"' "restored full message policy" 5 ||
    fail G-TRANSIENT-MESSAGE-CLOCK "full policy did not return"
pass G-TRANSIENT-MESSAGE-CLOCK "message list items zoom in/out over 100 ms ease-out-quad and a group's only card zooms out at the square of the item's scale; groups expand/collapse over 200 ms on the proof clock; Reduced Motion drops the item zoom and snaps group height; animations off are instant"
open_power_menu() {
    open_qs
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-$1.json" 20 --press "Power Off Menu"
}
open_power_menu power-menu || fail G-POWER-MENU "could not press the power button"
scrot "$ARTIFACTS/21-power-menu.png" >/dev/null
for label in "Suspend" "Restart…" "Power Off…" "Log Out…"; do
    showing "$ARTIFACTS/a11y-power-menu.json" "$label" ||
        fail G-POWER-MENU "no '$label' row in the power menu"
done
pass G-POWER-MENU "the power button opens Suspend, Restart…, Power Off…, Log Out…"

"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-power-dialog.json" 20 \
    --press "Power Off…" || fail G-POWER-DIALOG "could not press Power Off…"
scrot "$ARTIFACTS/22-end-session.png" >/dev/null
jq -e 'any(.[]; .showing and (.name | test("will power off automatically in [0-9]+ seconds")))' \
    "$ARTIFACTS/a11y-power-dialog.json" >/dev/null ||
    fail G-POWER-DIALOG "no end-session countdown showing"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-power-cancel.json" 20 \
    --press "Cancel" || fail G-POWER-DIALOG "could not press Cancel"
if jq -e 'any(.[]; .showing and (.name | test("automatically in")))' "$ARTIFACTS/a11y-power-cancel.json" >/dev/null; then
    fail G-POWER-DIALOG "the dialog stayed open after Cancel"
fi
[ ! -s "$POWER_LOG" ] || fail G-POWER-DIALOG "Cancel still called logind: $(cat "$POWER_LOG")"
pass G-POWER-DIALOG "Power Off… opens the countdown dialog and Cancel does nothing"

# Escape cancels too, as in GNOME: the dialog holds the keyboard
# (layer-shell keyboard exclusivity).
open_power_menu power-menu-esc || fail G-POWER-ESCAPE "could not reopen the power menu"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-power-esc.json" 20 \
    --press "Log Out…" || fail G-POWER-ESCAPE "could not press Log Out…"
sleep 1
xdotool key Escape
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-power-esc-after.json" 20 ||
    fail G-POWER-ESCAPE "accessibility dump failed"
if jq -e 'any(.[]; .showing and (.name | test("automatically in")))' "$ARTIFACTS/a11y-power-esc-after.json" >/dev/null; then
    fail G-POWER-ESCAPE "Escape left the end-session dialog up"
fi
pass G-POWER-ESCAPE "Escape dismisses the end-session dialog"

open_power_menu power-menu-2 || fail G-POWER-OFF "could not reopen the power menu"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-power-dialog-2.json" 20 \
    --press "Power Off…" || fail G-POWER-OFF "could not press Power Off…"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-power-confirm.json" 20 \
    --press "Power Off" || fail G-POWER-OFF "could not confirm"
end=$(($(date +%s) + 10))
until grep -q PowerOff "$POWER_LOG" 2>/dev/null || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
grep -q PowerOff "$POWER_LOG" || fail G-POWER-OFF "logind never got PowerOff"
pass G-POWER-OFF "confirming the dialog asks logind to power off"

# End session through org.gnome.SessionManager (#589, P-SY-07). As GNOME
# Shell 51's systemActions.js, Restart…, Power Off… and Log Out… ask the
# session manager (here the compositor's) for Reboot, Shutdown and
# Logout(0); the manager opens the shell's EndSessionDialog with the 60 s
# countdown and its logout inhibitors, and carries the confirmed end of the
# session out itself. dbus-monitor records the session bus traffic, and the
# logind stub records which process asked it.
bus_owner() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner "$1" 2>/dev/null | sed -n "s/^('\(.*\)',)$/\1/p"
}
bus_pid() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetConnectionUnixProcessID "$1" 2>/dev/null |
        sed -n 's/^(uint32 \([0-9]*\),)$/\1/p'
}
# Poll the shell's tree until the jq filter holds: the dialog opens after
# the session manager's round trip.
end_dump_until() {
    end_until=$(($(date +%s) + $3))
    while :; do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-$1.json" 5 >/dev/null 2>&1 &&
            jq -e "$2" "$ARTIFACTS/a11y-$1.json" >/dev/null && return 0
        [ "$(date +%s)" -gt "$end_until" ] && return 1
        sleep 0.5
    done
}
end_bus() {
    "$PY" "$ROOT/scripts/lib/tuna-end-session-bus.py" "$END_BUS_LOG" "$end_bus_mark" \
        "$END_SHELL" "$END_MANAGER" "$@" 2>>"$ARTIFACTS/end-session-bus-checks.log"
}
end_monitor() {
    END_BUS_LOG="$ARTIFACTS/end-session-bus-$1.log"
    dbus-monitor --session "type='method_call',interface='org.gnome.SessionManager'" \
        "type='method_call',interface='org.gnome.SessionManager.EndSessionDialog'" \
        "type='signal',interface='org.gnome.SessionManager.EndSessionDialog'" \
        "type='method_return'" "type='error'" >"$END_BUS_LOG" 2>&1 &
    END_MONITOR_PID=$!
    sleep 1
}
END_MANAGER=$(bus_owner org.gnome.SessionManager)
END_SHELL=$(bus_owner org.gnome.Shell)
MANAGER_PID=$(bus_pid "$END_MANAGER")
if [ -z "$MANAGER_PID" ] || [ "$(cat "/proc/$MANAGER_PID/comm" 2>/dev/null)" != tuna-compositor ]; then
    fail G-END-SESSION-RESTART "org.gnome.SessionManager is not the compositor's (pid '${MANAGER_PID}')"
fi
[ "$MANAGER_PID" != "$(bus_pid "$END_SHELL")" ] ||
    fail G-END-SESSION-RESTART "the shell owns org.gnome.SessionManager"
# An installed application holds a logout inhibitor (listed), a service a
# logout inhibitor and the application an idle one (both left out, as
# endSessionDialog.js _onInhibitorLoaded).
printf '[Desktop Entry]\nName=Proof Editor\nExec=true\nIcon=text-editor\nType=Application\n' \
    >"$XDG_DATA_HOME/applications/tuna-end-session-editor.desktop"
"$PY" -c '
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
for app, reason, flags in (("tuna-end-session-editor", "Unsaved document", 1),
                           ("tuna-end-session-sync", "Background sync", 1),
                           ("tuna-end-session-editor", "Playing video", 8)):
    bus.call_sync("org.gnome.SessionManager", "/org/gnome/SessionManager",
                  "org.gnome.SessionManager", "Inhibit",
                  GLib.Variant("(susu)", (app, 0, reason, flags)), None, 0, 5000, None)
print("ready", flush=True)
GLib.MainLoop().run()
' >"$ARTIFACTS/end-session-inhibitors.log" 2>&1 &
END_INHIBITOR_PID=$!
for _ in $(seq 1 20); do grep -q ready "$ARTIFACTS/end-session-inhibitors.log" && break; sleep 0.3; done
grep -q ready "$ARTIFACTS/end-session-inhibitors.log" ||
    fail G-END-SESSION-RESTART "the inhibiting application did not inhibit: $(cat "$ARTIFACTS/end-session-inhibitors.log")"
end_monitor dialogs
# $1 gate, $2 tag, $3 menu row, $4 manager method, $5 Open type, $6 the
# countdown's verb phrase, $7 the confirm button (empty: Cancel only).
end_session_gate() {
    end_bus_mark=$(($(wc -l <"$END_BUS_LOG") + 1))
    power_mark=$(wc -l <"$POWER_LOG")
    open_power_menu "end-$2" || fail "$1" "could not open the power menu"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-$2-press.json" 20 \
        --press "$3" || fail "$1" "could not press $3"
    end_dump_until "end-$2-open" "any(.[]; .showing and (.name | test(\"$6 automatically in 60 seconds\")))" 10 ||
        fail "$1" "$3 showed no 60 s countdown"
    end_dump_until "end-$2-apps" 'any(.[]; .showing and .name == "Some applications are busy or have unsaved work")
        and any(.[]; .showing and .name == "Proof Editor") and any(.[]; .showing and .name == "Unsaved document")' 10 ||
        fail "$1" "the dialog does not list the inhibiting application"
    for left_out in "Background sync" "Playing video"; do
        hidden "$ARTIFACTS/a11y-end-$2-apps.json" "$left_out" ||
            fail "$1" "the dialog lists '$left_out', which inhibits no logout of an application"
    done
    end_bus open "$4" "$5" some ||
        fail "$1" "$3 did not reach $4 on org.gnome.SessionManager and its Open($5, 0, 60, inhibitors)"
    # GNOME shows the countdown in steps of ten until the last ten seconds.
    end_dump_until "end-$2-50" "any(.[]; .showing and (.name | test(\"$6 automatically in 50 seconds\")))" 15 ||
        fail "$1" "the countdown did not step from 60 to 50 seconds"
    scrot "$ARTIFACTS/22-end-session-$2.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-$2-cancel.json" 20 \
        --press "Cancel" || fail "$1" "could not press Cancel"
    end_dump_until "end-$2-cancelled" '(any(.[]; .showing and (.name | test("automatically in"))) | not)' 5 ||
        fail "$1" "the dialog stayed open after Cancel"
    end_bus signal Canceled || fail "$1" "Cancel emitted no Canceled"
    if [ "$4" = Logout ]; then
        end_bus returned Logout || fail "$1" "Logout(0) was not answered once the dialog opened"
    else
        end_bus cancelled "$4" || fail "$1" "the manager did not fail $4 as cancelled"
    fi
    sleep 1
    [ "$(wc -l <"$POWER_LOG")" = "$power_mark" ] || fail "$1" "Cancel still reached logind: $(tail -n 1 "$POWER_LOG")"
    kill -0 "$COMPOSITOR_PID" 2>/dev/null || fail "$1" "Cancel ended the session"
    [ "$(bus_owner org.gnome.SessionManager)" = "$END_MANAGER" ] || fail "$1" "the session manager left after Cancel"
    [ -n "$7" ] || return 0
    end_bus_mark=$(($(wc -l <"$END_BUS_LOG") + 1))
    open_power_menu "end-$2-again" || fail "$1" "could not reopen the power menu"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-$2-press-again.json" 20 \
        --press "$3" || fail "$1" "could not press $3 again"
    end_dump_until "end-$2-reopened" "any(.[]; .showing and (.name | test(\"$6 automatically in\")))" 10 ||
        fail "$1" "$3 did not reopen the dialog"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-$2-confirm.json" 20 \
        --press "$7" || fail "$1" "could not press $7"
}

end_session_gate G-END-SESSION-RESTART restart "Restart…" Reboot 2 "will restart" Restart
end=$(($(date +%s) + 10))
until grep -q "^Reboot True pid=$MANAGER_PID$" "$POWER_LOG" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
grep -q "^Reboot True pid=$MANAGER_PID$" "$POWER_LOG" ||
    fail G-END-SESSION-RESTART "the session manager never asked logind to reboot: $(cat "$POWER_LOG")"
end_bus signal ConfirmedReboot || fail G-END-SESSION-RESTART "Restart emitted no ConfirmedReboot"
end_bus returned Reboot || fail G-END-SESSION-RESTART "the manager did not answer Reboot once confirmed"
pass G-END-SESSION-RESTART "Restart… asks org.gnome.SessionManager.Reboot, whose dialog lists the inhibiting app and counts down from 60; Cancel leaves the session, Restart has the manager ask logind Reboot(true)"

end_session_gate G-END-SESSION-POWEROFF poweroff "Power Off…" Shutdown 1 "will power off" "Power Off"
end=$(($(date +%s) + 10))
until grep -q "^PowerOff True pid=$MANAGER_PID$" "$POWER_LOG" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
grep -q "^PowerOff True pid=$MANAGER_PID$" "$POWER_LOG" ||
    fail G-END-SESSION-POWEROFF "the session manager never asked logind to power off: $(cat "$POWER_LOG")"
end_bus signal ConfirmedShutdown || fail G-END-SESSION-POWEROFF "Power Off emitted no ConfirmedShutdown"
end_bus returned Shutdown || fail G-END-SESSION-POWEROFF "the manager did not answer Shutdown once confirmed"
pass G-END-SESSION-POWEROFF "Power Off… asks org.gnome.SessionManager.Shutdown, whose dialog lists the inhibiting app and counts down from 60; Cancel leaves the session, Power Off has the manager ask logind PowerOff(true)"

# The rest of GNOME 51's endSessionDialog.js (P-SY-07): other users'
# sessions, the real name, the low-battery warning with offline updates,
# and Restart's Alt Boot Options. AccountsService answers for this gate
# only (the stub's opt-in "accounts"), so the rest of the proof keeps
# GNOME's no-AccountsService strings.
TUNA_STUB_SERVICES=accounts "$PY" "$ROOT/scripts/lib/tuna-service-stubs.py" "$BACKLIGHT" \
    >"$ARTIFACTS/stubs-accounts.log" 2>&1 &
ACCOUNTS_PID=$!
for _ in $(seq 1 20); do grep -q ready "$ARTIFACTS/stubs-accounts.log" && break; sleep 0.3; done
grep -q ready "$ARTIFACTS/stubs-accounts.log" || fail G-END-SESSION-REALNAME "the AccountsService stub did not start"
# $1 tag, $2 menu row, $3 jq filter the open dialog must meet.
end_open() {
    end_bus_mark=$(($(wc -l <"$END_BUS_LOG") + 1))
    open_power_menu "end-$1" || return 1
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-$1-press.json" 20 \
        --press "$2" || return 1
    end_dump_until "end-$1" "$3" 10
}
end_cancel() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-$1-cancel.json" 20 \
        --press "Cancel" || return 1
    end_dump_until "end-$1-cancelled" '(any(.[]; .showing and (.name | test("automatically"))) | not)' 5
}
me=$(id -un)
for row in "Restart…" "Power Off…"; do
    tag=users-$([ "$row" = "Restart…" ] && echo restart || echo poweroff)
    end_open "$tag" "$row" 'any(.[]; .showing and .name == "Other users are logged in")
        and any(.[]; .showing and .name == "alice") and any(.[]; .showing and .name == "Bob Builder (console)")
        and any(.[]; .showing and .name == "carol (remote)")' ||
        fail G-END-SESSION-USERS "$row did not list the other users' sessions"
    for left_out in dave gdm-greeter "$me" "dave (console)" "Proof Person"; do
        hidden "$ARTIFACTS/a11y-end-$tag.json" "$left_out" ||
            fail G-END-SESSION-USERS "$row lists '$left_out' (closing, greeter or this session)"
    done
    scrot "$ARTIFACTS/22-end-session-$tag.png" >/dev/null
    end_cancel "$tag" || fail G-END-SESSION-USERS "could not cancel $row"
done
pass G-END-SESSION-USERS "Restart… and Power Off… list alice, Bob Builder (console) and carol (remote) under \"Other users are logged in\", not the greeter, the closing session or this one"

end_open realname "Log Out…" 'any(.[]; .showing and .name == "Log Out Proof Person")
    and any(.[]; .showing and (.name | test("^Proof Person will be logged out automatically in 60 seconds$")))' ||
    fail G-END-SESSION-REALNAME "Log Out… did not name the user by their real name"
hidden "$ARTIFACTS/a11y-end-realname.json" "Other users are logged in" ||
    fail G-END-SESSION-REALNAME "Log Out… lists other users' sessions"
scrot "$ARTIFACTS/22-end-session-realname.png" >/dev/null
end_cancel realname || fail G-END-SESSION-REALNAME "could not cancel Log Out…"

# The accounts are followed while a dialog is open (#1210): the stub's
# setters emit accounts-daemon's Changed.
account_set() {
    gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.Accounts \
        --object-path "/org/freedesktop/Accounts/User$1" \
        --method "org.freedesktop.Accounts.User.$2" "$3" >/dev/null
}
# Pixels of the proof avatar's magenta on screen now.
avatar_pixels() {
    scrot -o "$ARTIFACTS/22-end-session-$1.png" >/dev/null
    "$PY" -c 'import sys
from PIL import Image
print(sum(1 for p in Image.open(sys.argv[1]).convert("RGB").getdata() if p == (255, 0, 255)))' \
        "$ARTIFACTS/22-end-session-$1.png"
}
"$PY" -c 'import sys
from PIL import Image
Image.new("RGB", (64, 64), (255, 0, 255)).save(sys.argv[1])' "$ARTIFACTS/proof-avatar.png"
end_open account-live "Restart…" 'any(.[]; .showing and .name == "Bob Builder (console)")' ||
    fail G-END-SESSION-ACCOUNT-LIVE "Restart… did not list bob's session"
[ "$(avatar_pixels account-before)" -lt 100 ] ||
    fail G-END-SESSION-ACCOUNT-LIVE "the proof avatar's colour is on screen before it is set"
account_set 1002 SetRealName "Robert Builder" || fail G-END-SESSION-ACCOUNT-LIVE "could not rename bob"
end_dump_until end-account-renamed 'any(.[]; .showing and .name == "Robert Builder (console)")
    and (any(.[]; .showing and .name == "Bob Builder (console)") | not)' 5 ||
    fail G-END-SESSION-ACCOUNT-LIVE "bob's new real name did not reach the open dialog"
account_set 1002 SetIconFile "$ARTIFACTS/proof-avatar.png" ||
    fail G-END-SESSION-ACCOUNT-LIVE "could not set bob's avatar"
end=$(($(date +%s) + 5))
until [ "$(avatar_pixels account-after)" -gt 2000 ]; do
    [ "$(date +%s)" -le "$end" ] ||
        fail G-END-SESSION-ACCOUNT-LIVE "bob's new avatar did not reach the open dialog"
    sleep 0.3
done
end_cancel account-live || fail G-END-SESSION-ACCOUNT-LIVE "could not cancel Restart…"
end_open account-live-name "Log Out…" 'any(.[]; .showing and .name == "Log Out Proof Person")' ||
    fail G-END-SESSION-ACCOUNT-LIVE "Log Out… did not name the user"
account_set "$(id -u)" SetRealName "Renamed Person" ||
    fail G-END-SESSION-ACCOUNT-LIVE "could not rename the user"
end_dump_until end-account-logout-renamed 'any(.[]; .showing and .name == "Log Out Renamed Person")
    and any(.[]; .showing and (.name | test("^Renamed Person will be logged out automatically in")))' 5 ||
    fail G-END-SESSION-ACCOUNT-LIVE "the new real name did not reach the open Log Out… dialog"
end_cancel account-live-name || fail G-END-SESSION-ACCOUNT-LIVE "could not cancel Log Out…"
pass G-END-SESSION-ACCOUNT-LIVE "a new AccountsService real name and avatar reach Restart…'s open session row, and a new real name the open Log Out… dialog"

kill "$ACCOUNTS_PID" 2>/dev/null || true
wait "$ACCOUNTS_PID" 2>/dev/null || true
end_open no-accounts "Log Out…" 'any(.[]; .showing and .name == "Log Out")
    and any(.[]; .showing and (.name | test("^You will be logged out automatically in")))' ||
    fail G-END-SESSION-REALNAME "without AccountsService Log Out… did not fall back to GNOME's plain strings"
end_cancel no-accounts || fail G-END-SESSION-REALNAME "could not cancel Log Out…"
pass G-END-SESSION-REALNAME "Log Out… reads \"Log Out Proof Person\" from AccountsService and falls back to \"Log Out\" without it"

# Registered clients (#1210): the manager asks each QueryEndSession before
# it opens the dialog. One objects while its flag file exists, the other
# always agrees; both are installed applications, so either would be listed.
for client in objector agreer; do
    printf '[Desktop Entry]\nName=Proof %s\nExec=true\nIcon=text-editor\nType=Application\n' "$client" \
        >"$XDG_DATA_HOME/applications/tuna-end-session-$client.desktop"
done
END_CLIENT_OBJECTS="$ARTIFACTS/end-session-client-objects"
END_CLIENT_LOG="$ARTIFACTS/end-session-clients.log"
: >"$END_CLIENT_OBJECTS"
"$PY" - "$END_CLIENT_OBJECTS" >"$END_CLIENT_LOG" 2>&1 <<'PYCLIENTS' &
import os
import sys
from gi.repository import Gio, GLib
MANAGER = "org.gnome.SessionManager"
PRIVATE = "org.gnome.SessionManager.ClientPrivate"
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
names = {}
def on_signal(c, sender, path, iface, member, params):
    name = names[path]
    print(name, member, flush=True)
    if member in ("QueryEndSession", "EndSession"):
        objects = member == "QueryEndSession" and name == "objector" and os.path.exists(sys.argv[1])
        answer = (False, "Unsaved drawing") if objects else (True, "")
        c.call(MANAGER, path, PRIVATE, "EndSessionResponse", GLib.Variant("(bs)", answer),
               None, Gio.DBusCallFlags.NONE, 5000, None, None)
for name in ("objector", "agreer"):
    path = bus.call_sync(MANAGER, "/org/gnome/SessionManager", MANAGER, "RegisterClient",
                         GLib.Variant("(ss)", (f"tuna-end-session-{name}", "")),
                         None, Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
    names[path] = name
    bus.signal_subscribe(MANAGER, PRIVATE, None, path, None, Gio.DBusSignalFlags.NONE, on_signal)
print("ready", flush=True)
GLib.MainLoop().run()
PYCLIENTS
END_CLIENTS_PID=$!
for _ in $(seq 1 20); do grep -q ready "$END_CLIENT_LOG" && break; sleep 0.3; done
grep -q ready "$END_CLIENT_LOG" || fail G-END-SESSION-CLIENTS "the clients did not register: $(cat "$END_CLIENT_LOG")"
# $1 a client, $2 a signal, $3 how often it has arrived by now (within 5 s).
client_heard() {
    heard_until=$(($(date +%s) + 5))
    until [ "$(grep -c "^$1 $2$" "$END_CLIENT_LOG")" = "$3" ]; do
        [ "$(date +%s)" -le "$heard_until" ] || return 1
        sleep 0.2
    done
}
end_open clients-objecting "Restart…" 'any(.[]; .showing and .name == "Proof objector")
    and any(.[]; .showing and .name == "Unsaved drawing")' ||
    fail G-END-SESSION-CLIENTS "Restart… did not list the client that objected to QueryEndSession"
hidden "$ARTIFACTS/a11y-end-clients-objecting.json" "Proof agreer" ||
    fail G-END-SESSION-CLIENTS "Restart… lists the client that agreed"
for client in objector agreer; do
    client_heard "$client" QueryEndSession 1 ||
        fail G-END-SESSION-CLIENTS "the $client was not asked QueryEndSession once: $(cat "$END_CLIENT_LOG")"
done
end_cancel clients-objecting || fail G-END-SESSION-CLIENTS "could not cancel Restart…"
for client in objector agreer; do
    client_heard "$client" CancelEndSession 1 ||
        fail G-END-SESSION-CLIENTS "Cancel did not reach the $client: $(cat "$END_CLIENT_LOG")"
done
rm -f "$END_CLIENT_OBJECTS"
# The editor's own inhibitor still lists it, once its row has loaded.
end_open clients-agreeing "Restart…" 'any(.[]; .showing and .name == "Proof Editor")' ||
    fail G-END-SESSION-CLIENTS "Restart… did not open once both clients agree"
client_heard objector QueryEndSession 2 || fail G-END-SESSION-CLIENTS "the objector was not asked again"
for client in objector agreer; do
    hidden "$ARTIFACTS/a11y-end-clients-agreeing.json" "Proof $client" ||
        fail G-END-SESSION-CLIENTS "Restart… lists the $client, which agreed"
done
end_cancel clients-agreeing || fail G-END-SESSION-CLIENTS "could not cancel the second Restart…"
kill "$END_CLIENTS_PID" 2>/dev/null || true
wait "$END_CLIENTS_PID" 2>/dev/null || true
pass G-END-SESSION-CLIENTS "registered clients are asked QueryEndSession before Restart…'s dialog, which lists only the one that objects and neither once both agree; Cancel sends both CancelEndSession"

# gnome-software's OfflineUpdates on the session bus: GetState answers
# the state file; SetAction and Cancel are logged.
SOFTWARE_STATE="$ARTIFACTS/offline-update-state"
SOFTWARE_LOG="$ARTIFACTS/offline-update.log"
SOFTWARE_DELAY="$ARTIFACTS/offline-update-delay"
SOFTWARE_TRACE="$ARTIFACTS/offline-update-trace"
: >"$SOFTWARE_DELAY"
: >"$SOFTWARE_TRACE"
: >"$SOFTWARE_LOG"
echo prepared >"$SOFTWARE_STATE"
software_start() {
: >"$ARTIFACTS/offline-update-stub.log"
"$PY" - "$SOFTWARE_STATE" "$SOFTWARE_LOG" "$SOFTWARE_DELAY" "$SOFTWARE_TRACE" >"$ARTIFACTS/offline-update-stub.log" 2>&1 <<'PYSOFT' &
import sys
from gi.repository import Gio, GLib
state_file, log_file, delay_file, trace_file = sys.argv[1:5]
node = Gio.DBusNodeInfo.new_for_xml("""<node><interface name="org.gnome.Software.OfflineUpdates">
<method name="GetState"><arg type="s" direction="out"/></method><method name="Cancel"/>
<method name="SetAction"><arg type="s" direction="in"/></method></interface></node>""")
def call(c, sender, path, iface, method, params, invocation):
    with open(trace_file, "a") as fh:
        fh.write(method + "\n")
    result = None
    if method == "GetState":
        result = GLib.Variant("(s)", (open(state_file).read().strip(),))
    else:
        with open(log_file, "a") as fh:
            fh.write(f"{method} {' '.join(map(str, params.unpack()))}".rstrip() + "\n")
    delay = open(delay_file).read().split()
    if delay and delay[0] == method:
        def reply():
            invocation.return_value(result)
            return GLib.SOURCE_REMOVE
        GLib.timeout_add(int(delay[1]), reply)
    else:
        invocation.return_value(result)
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
bus.register_object("/org/gnome/Software/OfflineUpdates", node.interfaces[0], call, None, None)
Gio.bus_own_name_on_connection(bus, "org.gnome.Software", Gio.BusNameOwnerFlags.NONE, None, None)
print("ready", flush=True)
GLib.MainLoop().run()
PYSOFT
SOFTWARE_PID=$!
for _ in $(seq 1 20); do grep -q ready "$ARTIFACTS/offline-update-stub.log" && break; sleep 0.3; done
grep -q ready "$ARTIFACTS/offline-update-stub.log"
}
software_start || fail G-END-SESSION-BATTERY "the gnome-software stub did not start"
upower_set() {
    gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.UPower \
        --object-path /org/freedesktop/UPower/devices/DisplayDevice \
        --method org.freedesktop.DBus.Properties.Set org.freedesktop.UPower.Device "$1" "$2" >/dev/null
}
upower_set Percentage '<20.0>'
upower_set State '<uint32 2>'
upower_set IsPresent '<true>'
WARNING="Low battery power: please plug in before installing updates"
end_open battery-prepared "Power Off…" 'any(.[]; .showing and .name == "Install pending software updates" and (.checked | not))
    and any(.[]; .showing and .name == "Power Off")' ||
    fail G-END-SESSION-BATTERY "with a prepared update and a low battery Power Off… did not offer the unchecked update box"
hidden "$ARTIFACTS/a11y-end-battery-prepared.json" "$WARNING" ||
    fail G-END-SESSION-BATTERY "the warning showed with no update to install"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-battery-check.json" 20 \
    --press "Install pending software updates" || fail G-END-SESSION-BATTERY "could not check the update box"
end_dump_until end-battery-checked "any(.[]; .showing and .name == \"$WARNING\")
    and any(.[]; .showing and .name == \"Install Updates & Power Off\")" 5 ||
    fail G-END-SESSION-BATTERY "checking the update box did not show the low-battery warning and GNOME's title"
scrot "$ARTIFACTS/22-end-session-battery.png" >/dev/null
end_cancel battery-prepared || fail G-END-SESSION-BATTERY "could not cancel Power Off…"
echo scheduled >"$SOFTWARE_STATE"
end_open battery-scheduled "Restart…" "any(.[]; .showing and .name == \"Restart & Install Updates\")
    and any(.[]; .showing and (.name | test(\"^The system will automatically restart and install updates in 60 seconds$\")))
    and any(.[]; .showing and .name == \"Restart & Install\") and any(.[]; .showing and .name == \"$WARNING\")" ||
    fail G-END-SESSION-BATTERY "a scheduled update did not open GNOME's Restart & Install Updates with the warning"
hidden "$ARTIFACTS/a11y-end-battery-scheduled.json" "Install pending software updates" ||
    fail G-END-SESSION-BATTERY "Restart & Install Updates offered the update box"
upower_set State '<uint32 1>'
end_dump_until end-battery-charging "(any(.[]; .showing and .name == \"$WARNING\") | not)
    and any(.[]; .showing and .name == \"Restart & Install Updates\")" 5 ||
    fail G-END-SESSION-BATTERY "the warning stayed once the battery charged"
end_cancel battery-scheduled || fail G-END-SESSION-BATTERY "could not cancel Restart & Install Updates"
upower_set State '<uint32 2>'
echo none >"$SOFTWARE_STATE"
end_open battery-none "Restart…" 'any(.[]; .showing and .name == "Restart") and any(.[]; .showing and (.name | test("will restart automatically in 60")))' ||
    fail G-END-SESSION-BATTERY "without updates Restart… did not open plainly"
for absent in "$WARNING" "Install pending software updates"; do
    hidden "$ARTIFACTS/a11y-end-battery-none.json" "$absent" ||
        fail G-END-SESSION-BATTERY "without updates the dialog shows '$absent'"
done
end_cancel battery-none || fail G-END-SESSION-BATTERY "could not cancel Restart…"
[ ! -s "$SOFTWARE_LOG" ] || fail G-END-SESSION-BATTERY "cancelling told gnome-software: $(cat "$SOFTWARE_LOG")"

# Exercise outstanding service replies, not just a pure generation
# helper: neither Close nor a newer Open may be undone by an old one.
# The stub traces method receipt before delaying its reply.
end_direct() {
    direct_method=$1
    shift
    timeout 15 gdbus call --session --dest org.gnome.Shell \
        --object-path /org/gnome/SessionManager/EndSessionDialog \
        --method "org.gnome.SessionManager.EndSessionDialog.$direct_method" "$@"
}
software_received() {
    received_until=$(($(date +%s) + 5))
    until [ "$(grep -c "^$1$" "$SOFTWARE_TRACE")" -gt "$2" ]; do
        [ "$(date +%s)" -le "$received_until" ] || return 1
        sleep 0.1
    done
}
echo 'GetState 2000' >"$SOFTWARE_DELAY"
trace_mark=$(grep -c '^GetState$' "$SOFTWARE_TRACE")
end_direct Open 1 0 60 '[]' >"$ARTIFACTS/end-async-close-call.log" 2>&1 &
END_OPEN_PID=$!
software_received GetState "$trace_mark" || fail G-END-SESSION-ASYNC "GetState never reached the stub"
end_direct Close >/dev/null || fail G-END-SESSION-ASYNC "Close failed during GetState"
if wait "$END_OPEN_PID"; then fail G-END-SESSION-ASYNC "the invalidated Open succeeded after Close"; fi
end_dump_until end-async-closed '(any(.[]; .showing and (.name | test("automatically"))) | not)' 5 ||
    fail G-END-SESSION-ASYNC "the delayed Open reopened after Close"
trace_mark=$(grep -c '^GetState$' "$SOFTWARE_TRACE")
end_direct Open 1 0 60 '[]' >"$ARTIFACTS/end-async-old-open.log" 2>&1 &
END_OPEN_PID=$!
software_received GetState "$trace_mark" || fail G-END-SESSION-ASYNC "the old Open never reached GetState"
: >"$SOFTWARE_DELAY"
end_direct Open 2 0 60 '[]' >/dev/null || fail G-END-SESSION-ASYNC "the newer Open failed"
if wait "$END_OPEN_PID"; then fail G-END-SESSION-ASYNC "the older Open superseded the newer one"; fi
end_dump_until end-async-newer 'any(.[]; .showing and (.name | test("^The system will restart automatically in")))' 5 ||
    fail G-END-SESSION-ASYNC "the delayed Power Off replaced the newer Restart"
end_direct Close >/dev/null || fail G-END-SESSION-ASYNC "Close failed after overlapping Opens"

# A confirmed Power Off awaits Cancel of a prepared update. Replace it
# with Restart before Cancel returns: no old ConfirmedShutdown (nor any
# other confirmation) may answer that new dialog.
echo prepared >"$SOFTWARE_STATE"
end_direct Open 1 0 60 '[]' >/dev/null || fail G-END-SESSION-ASYNC "Power Off Open failed"
end_dump_until end-async-confirm-open 'any(.[]; .showing and .name == "Install pending software updates" and (.checked | not))' 5 ||
    fail G-END-SESSION-ASYNC "Power Off did not offer the unchecked prepared update"
echo 'Cancel 2000' >"$SOFTWARE_DELAY"
trace_mark=$(grep -c '^Cancel$' "$SOFTWARE_TRACE" || true)
end_bus_mark=$(($(wc -l <"$END_BUS_LOG") + 1))
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-async-confirm.json" 20 \
    --press "Power Off" || fail G-END-SESSION-ASYNC "could not confirm Power Off"
software_received Cancel "$trace_mark" || fail G-END-SESSION-ASYNC "the confirmation did not reach Cancel"
echo none >"$SOFTWARE_STATE"
end_direct Open 2 0 60 '[]' >/dev/null || fail G-END-SESSION-ASYNC "the replacement Restart failed"
sleep 3
end_dump_until end-async-confirm-newer 'any(.[]; .showing and (.name | test("^The system will restart automatically in")))' 5 ||
    fail G-END-SESSION-ASYNC "the old confirmation dismissed the newer Restart"
for signal in ConfirmedShutdown ConfirmedReboot ConfirmedLogout; do
    if end_bus signal "$signal"; then fail G-END-SESSION-ASYNC "the old confirmation emitted $signal for the newer dialog"; fi
done
end_direct Close >/dev/null || fail G-END-SESSION-ASYNC "Close failed after the stale confirmation"
# Close while a confirmation awaits its service reply still answers the
# manager with Closed, rather than leaving Shutdown/Reboot waiting.
echo prepared >"$SOFTWARE_STATE"
end_direct Open 1 0 60 '[]' >/dev/null || fail G-END-SESSION-ASYNC "Power Off Open failed before Close"
trace_mark=$(grep -c '^Cancel$' "$SOFTWARE_TRACE")
end_bus_mark=$(($(wc -l <"$END_BUS_LOG") + 1))
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-async-confirm-close.json" 20 \
    --press "Power Off" || fail G-END-SESSION-ASYNC "could not confirm Power Off before Close"
software_received Cancel "$trace_mark" || fail G-END-SESSION-ASYNC "the closing confirmation did not reach Cancel"
end_direct Close >/dev/null || fail G-END-SESSION-ASYNC "Close failed during the confirmation"
sleep 3
end_bus signal Closed || fail G-END-SESSION-ASYNC "Close during confirmation emitted no Closed"
if end_bus signal ConfirmedShutdown; then fail G-END-SESSION-ASYNC "the closed confirmation emitted ConfirmedShutdown"; fi
end_dump_until end-async-confirm-closed '(any(.[]; .showing and (.name | test("automatically"))) | not)' 5 ||
    fail G-END-SESSION-ASYNC "the dialog survived Close during confirmation"
: >"$SOFTWARE_DELAY"
pass G-END-SESSION-ASYNC "delayed update calls cannot reopen after Close, replace a newer Open or confirm its dialog"
upower_set IsPresent '<false>'
upower_set Percentage '<37.0>'
kill "$SOFTWARE_PID" 2>/dev/null || true
pass G-END-SESSION-BATTERY "below 30 % discharging, a prepared update's box starts unchecked and checking it warns; a scheduled one opens Restart & Install Updates warned until charging; no updates, no warning"

end_open boot-poweroff "Power Off…" 'any(.[]; .showing and (.name | test("will power off automatically in 60")))' ||
    fail G-END-SESSION-BOOT-OPTIONS "Power Off… did not open"
xdotool keydown Alt_L
sleep 0.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-boot-poweroff-alt.json" 20 ||
    { xdotool keyup Alt_L; fail G-END-SESSION-BOOT-OPTIONS "accessibility dump failed"; }
xdotool keyup Alt_L
{ button_showing "$ARTIFACTS/a11y-end-boot-poweroff-alt.json" "Power Off" &&
    hidden "$ARTIFACTS/a11y-end-boot-poweroff-alt.json" "Boot Options"; } ||
    fail G-END-SESSION-BOOT-OPTIONS "Alt on Power Off… offered Boot Options"
end_cancel boot-poweroff || fail G-END-SESSION-BOOT-OPTIONS "could not cancel Power Off…"
end_open boot "Restart…" 'any(.[]; .showing and (.name | test("will restart automatically in 60")))' ||
    fail G-END-SESSION-BOOT-OPTIONS "Restart… did not open"
{ button_showing "$ARTIFACTS/a11y-end-boot.json" "Restart" && hidden "$ARTIFACTS/a11y-end-boot.json" "Boot Options"; } ||
    fail G-END-SESSION-BOOT-OPTIONS "Boot Options showed without Alt"
xdotool keydown Alt_L
end_dump_until end-boot-alt 'any(.[]; .showing and .name == "Boot Options")
    and (any(.[]; .showing and .name == "Restart" and (.role == "push button" or .role == "button")) | not)' 5 ||
    { xdotool keyup Alt_L; fail G-END-SESSION-BOOT-OPTIONS "holding Alt did not swap Restart for Boot Options"; }
scrot "$ARTIFACTS/22-end-session-boot-options.png" >/dev/null
xdotool keyup Alt_L
end_dump_until end-boot-released '(any(.[]; .showing and .name == "Boot Options") | not)
    and any(.[]; .showing and .name == "Restart" and (.role == "push button" or .role == "button"))' 5 ||
    fail G-END-SESSION-BOOT-OPTIONS "releasing Alt did not bring Restart back"
power_mark=$(wc -l <"$POWER_LOG")
xdotool keydown Alt_L
end_dump_until end-boot-alt-again 'any(.[]; .showing and .name == "Boot Options")' 5 ||
    { xdotool keyup Alt_L; fail G-END-SESSION-BOOT-OPTIONS "holding Alt again did not show Boot Options"; }
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-boot-press.json" 20 \
    --press "Boot Options" || { xdotool keyup Alt_L; fail G-END-SESSION-BOOT-OPTIONS "could not press Boot Options"; }
xdotool keyup Alt_L
end=$(($(date +%s) + 10))
until tail -n +"$((power_mark + 1))" "$POWER_LOG" | grep -q "^Reboot True pid=$MANAGER_PID$" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
boot_calls=$(tail -n +"$((power_mark + 1))" "$POWER_LOG")
{ [ "$(printf '%s\n' "$boot_calls" | sed -n 1p)" = "SetRebootToBootLoaderMenu 60000000 pid=$(bus_pid "$END_SHELL")" ] &&
    [ "$(printf '%s\n' "$boot_calls" | sed -n 2p)" = "Reboot True pid=$MANAGER_PID" ]; } ||
    fail G-END-SESSION-BOOT-OPTIONS "Boot Options did not set the boot loader menu before the manager's Reboot: $boot_calls"
end_bus signal ConfirmedReboot || fail G-END-SESSION-BOOT-OPTIONS "Boot Options emitted no ConfirmedReboot"
pass G-END-SESSION-BOOT-OPTIONS "holding Alt swaps Restart for Boot Options (not on Power Off…), which sets logind's 60 s boot loader menu before the manager's Reboot(true)"

# Log Out…'s confirmation ends the session, so it runs last (below).
end_session_gate G-END-SESSION-LOGOUT logout "Log Out…" Logout 0 "logged out" ""
kill "$END_INHIBITOR_PID" 2>/dev/null || true
kill "$END_MONITOR_PID" 2>/dev/null || true
rm -f "$XDG_DATA_HOME/applications/tuna-end-session-editor.desktop"

# Administrative lockdown (#357, P-ST-05): GNOME 51's org.gnome.desktop.lockdown
# keys flipped live, the shell's real behaviour observed, then restored.
lockdown_dump() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lockdown-$1.json" 20
}
# disable-log-out: Log Out…, Restart… and Power Off… leave the open power menu
# live (gnome-session refuses CanShutdown/CanReboot/Logout); Suspend stays.
open_power_menu lockdown-menu || fail G-LOCKDOWN-LOG-OUT "could not open the power menu"
for label in "Suspend" "Restart…" "Power Off…" "Log Out…"; do
    showing "$ARTIFACTS/a11y-lockdown-menu.json" "$label" ||
        fail G-LOCKDOWN-LOG-OUT "baseline power menu lacks '$label'"
done
tuna_gsettings_set org.gnome.desktop.lockdown disable-log-out true
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lockdown-logout.json" 20 ||
    fail G-LOCKDOWN-LOG-OUT "accessibility dump failed"
scrot "$ARTIFACTS/22l-lockdown-log-out.png" >/dev/null
for label in "Restart…" "Power Off…" "Log Out…"; do
    hidden "$ARTIFACTS/a11y-lockdown-logout.json" "$label" ||
        fail G-LOCKDOWN-LOG-OUT "'$label' still offered with disable-log-out"
done
showing "$ARTIFACTS/a11y-lockdown-logout.json" "Suspend" ||
    fail G-LOCKDOWN-LOG-OUT "disable-log-out hid Suspend, which GNOME keeps"
tuna_gsettings_reset org.gnome.desktop.lockdown disable-log-out
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lockdown-logout-restored.json" 20 ||
    fail G-LOCKDOWN-LOG-OUT "accessibility dump failed"
for label in "Suspend" "Restart…" "Power Off…" "Log Out…"; do
    showing "$ARTIFACTS/a11y-lockdown-logout-restored.json" "$label" ||
        fail G-LOCKDOWN-LOG-OUT "'$label' did not return when disable-log-out was reset"
done
open_qs
pass G-LOCKDOWN-LOG-OUT "disable-log-out removes Log Out…, Restart… and Power Off… from the open menu live, keeps Suspend, and restores them"

# disable-lock-screen: idle never locks, the compositor backstop denies Lock,
# the Lock button hides, Super+L and ScreenSaver.Lock leave the session unlocked.
tuna_gsettings_set org.gnome.desktop.lockdown disable-lock-screen true
cstate '(.lock_screen_allowed | not) and .idle_timeout_ms > 1e18 and (.locked | not)' "lock screen disabled" ||
    fail G-LOCKDOWN-LOCK "disable-lock-screen did not reach the idle lock and the compositor backstop"
open_qs
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lockdown-lock.json" 20 ||
    fail G-LOCKDOWN-LOCK "accessibility dump failed"
! button_showing "$ARTIFACTS/a11y-lockdown-lock.json" "Lock Screen" ||
    fail G-LOCKDOWN-LOCK "the Lock button still shows with disable-lock-screen"
showing "$ARTIFACTS/a11y-lockdown-lock.json" "Power Off Menu" ||
    fail G-LOCKDOWN-LOCK "quick settings did not open for the Lock check"
open_qs
lockdown_mark=$(log_mark)
xdotool key super+l
# The compositor takes the lock keys itself (lock_shortcut.rs) and refuses them.
log_wait "$lockdown_mark" "lock shortcut refused by administrator policy" 10 ||
    fail G-LOCKDOWN-LOCK "Super+L was not refused by the compositor"
if gdbus call --session --dest org.gnome.ScreenSaver --object-path /org/gnome/ScreenSaver \
    --method org.gnome.ScreenSaver.Lock >"$ARTIFACTS/lockdown-screensaver-lock.log" 2>&1; then
    fail G-LOCKDOWN-LOCK "org.gnome.ScreenSaver.Lock succeeded with disable-lock-screen"
fi
sleep 2
jq -e '(.locked | not) and (.lock_screen_allowed | not)' "$CSTATE" >/dev/null ||
    fail G-LOCKDOWN-LOCK "the session locked with disable-lock-screen: $(jq -c '{locked, lock_screen_allowed}' "$CSTATE")"
tuna_gsettings_reset org.gnome.desktop.lockdown disable-lock-screen
cstate '.lock_screen_allowed and .idle_timeout_ms < 1e18 and (.locked | not)' "lock screen allowed again" ||
    fail G-LOCKDOWN-LOCK "resetting disable-lock-screen did not restore the idle lock and the backstop"
open_qs
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lockdown-lock-restored.json" 20 ||
    fail G-LOCKDOWN-LOCK "accessibility dump failed"
button_showing "$ARTIFACTS/a11y-lockdown-lock-restored.json" "Lock Screen" ||
    fail G-LOCKDOWN-LOCK "the Lock button did not return"
open_qs
pass G-LOCKDOWN-LOCK "disable-lock-screen turns the idle lock and compositor Lock off, hides Lock, refuses Super+L and ScreenSaver.Lock without locking, and restores"

# disable-command-line: Alt+F2 opens GNOME's Run a Command dialog and runs a
# line; denied, Alt+F2 shows nothing; reset, it opens again.
run_marker="/tmp/tuna-run-dialog-$$"
rm -f "$run_marker"
xdotool key alt+F2
sleep 1.5
lockdown_dump run-open || fail G-LOCKDOWN-COMMAND-LINE "accessibility dump failed"
scrot "$ARTIFACTS/22m-run-dialog.png" >/dev/null
showing "$ARTIFACTS/a11y-lockdown-run-open.json" "Run a Command" ||
    fail G-LOCKDOWN-COMMAND-LINE "Alt+F2 did not open the Run a Command dialog"
xdotool type --delay 30 "touch $run_marker"
xdotool key Return
end=$(($(date +%s) + 10))
until [ -e "$run_marker" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
[ -e "$run_marker" ] || fail G-LOCKDOWN-COMMAND-LINE "the run dialog did not run its command line"
rm -f "$run_marker"
sleep 1
lockdown_dump run-ran || fail G-LOCKDOWN-COMMAND-LINE "accessibility dump failed"
hidden "$ARTIFACTS/a11y-lockdown-run-ran.json" "Run a Command" ||
    fail G-LOCKDOWN-COMMAND-LINE "the dialog stayed open after a successful run"
tuna_gsettings_set org.gnome.desktop.lockdown disable-command-line true
sleep 1.5
lockdown_mark=$(log_mark)
xdotool key alt+F2
log_wait "$lockdown_mark" "run dialog refused by administrator policy" 10 ||
    fail G-LOCKDOWN-COMMAND-LINE "Alt+F2 was not refused with disable-command-line"
sleep 1
lockdown_dump run-denied || fail G-LOCKDOWN-COMMAND-LINE "accessibility dump failed"
hidden "$ARTIFACTS/a11y-lockdown-run-denied.json" "Run a Command" ||
    fail G-LOCKDOWN-COMMAND-LINE "Alt+F2 opened the dialog with disable-command-line"
tuna_gsettings_reset org.gnome.desktop.lockdown disable-command-line
sleep 1.5
xdotool key alt+F2
sleep 1.5
lockdown_dump run-restored || fail G-LOCKDOWN-COMMAND-LINE "accessibility dump failed"
showing "$ARTIFACTS/a11y-lockdown-run-restored.json" "Run a Command" ||
    fail G-LOCKDOWN-COMMAND-LINE "Alt+F2 did not open the dialog after the reset"
xdotool key Escape
sleep 1
lockdown_dump run-closed || fail G-LOCKDOWN-COMMAND-LINE "accessibility dump failed"
hidden "$ARTIFACTS/a11y-lockdown-run-closed.json" "Run a Command" ||
    fail G-LOCKDOWN-COMMAND-LINE "Escape did not close the run dialog"
pass G-LOCKDOWN-COMMAND-LINE "Alt+F2 opens Run a Command and runs a line; disable-command-line refuses it live; reset restores it"

# disable-save-to-disk: the screenshot key keeps the shot on the clipboard
# only (screenshot.js _storeScreenshot), never in Pictures/Screenshots,
# the installed portal's org.gnome.Shell.Screenshot is refused, and
# screencasts refuse to start.
shots_before="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null | wc -l)"
tuna_gsettings_set org.gnome.desktop.lockdown disable-save-to-disk true
sleep 1.5
lockdown_mark=$(log_mark)
xdotool key shift+Print
log_wait "$lockdown_mark" "screenshot kept on the clipboard (disable-save-to-disk)" 15 ||
    fail G-LOCKDOWN-SAVE-TO-DISK "the screenshot key did not capture to the clipboard"
sleep 1
[ "$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null | wc -l)" = "$shots_before" ] ||
    fail G-LOCKDOWN-SAVE-TO-DISK "a screenshot file was written with disable-save-to-disk"
[ ! -e "${XDG_RUNTIME_DIR:?}/tuna-screenshot-clip.png" ] ||
    fail G-LOCKDOWN-SAVE-TO-DISK "the private capture file was left behind"
rm -f "$ARTIFACTS/portal-probe-lockdown.png"
portal_probe lockdown org.gnome.Shell.Screenshot.Screenshot "(false, false, '$ARTIFACTS/portal-probe-lockdown.png')"
grep -q '^error org\.freedesktop\.DBus\.Error\.AccessDenied .*Saving to disk is disabled' "$ARTIFACTS/portal-probe-lockdown.txt" ||
    fail G-LOCKDOWN-SAVE-TO-DISK "portal Screenshot was not refused under disable-save-to-disk: $(cat "$ARTIFACTS/portal-probe-lockdown.txt")"
[ ! -e "$ARTIFACTS/portal-probe-lockdown.png" ] ||
    fail G-LOCKDOWN-SAVE-TO-DISK "refused portal Screenshot wrote a file"
if [ -n "$PW_PIDS" ] && command -v gst-launch-1.0 >/dev/null 2>&1; then
    casts_before="$(find "$XDG_VIDEOS_DIR/Screencasts" -name 'Screencast From *.webm' 2>/dev/null | wc -l)"
    xdotool key Print
    end=$(($(date +%s) + 20))
    until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lockdown-cast-open.json" 5 >/dev/null 2>&1 &&
        showing "$ARTIFACTS/a11y-lockdown-cast-open.json" "Capture" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.5; done
    showing "$ARTIFACTS/a11y-lockdown-cast-open.json" "Capture" ||
        fail G-LOCKDOWN-SAVE-TO-DISK "Print did not open the screenshot UI under disable-save-to-disk"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lockdown-cast-switch.json" 20 \
        --press "Record Screen" || fail G-LOCKDOWN-SAVE-TO-DISK "could not switch to Record Screen"
    cast_mark=$(log_mark)
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lockdown-cast-capture.json" 20 \
        --press "Capture" || fail G-LOCKDOWN-SAVE-TO-DISK "could not press Capture in Record Screen mode"
    log_wait "$cast_mark" "screencast did not start: Saving to disk is disabled" 15 ||
        fail G-LOCKDOWN-SAVE-TO-DISK "screencast start was not refused under disable-save-to-disk"
    sleep 1
    lockdown_dump cast-after || fail G-LOCKDOWN-SAVE-TO-DISK "accessibility dump after refused screencast failed"
    ! showing "$ARTIFACTS/a11y-lockdown-cast-after.json" "Stop Screencast" ||
        fail G-LOCKDOWN-SAVE-TO-DISK "Stop Screencast indicator showed under disable-save-to-disk"
    pw-dump >"$ARTIFACTS/pipewire-lockdown-cast.json"
    jq -e 'all(.[]; .type != "PipeWire:Interface:Node" or ((.info.props["node.name"] // "" | contains("tuna-screen-cast") | not) and (.info.props["media.name"] // "" | contains("tuna-screen-cast") | not)))' "$ARTIFACTS/pipewire-lockdown-cast.json" >/dev/null ||
        fail G-LOCKDOWN-SAVE-TO-DISK "refused screencast created a PipeWire capture node"
    [ "$(find "$XDG_VIDEOS_DIR/Screencasts" -name 'Screencast From *.webm' 2>/dev/null | wc -l)" = "$casts_before" ] ||
        fail G-LOCKDOWN-SAVE-TO-DISK "refused screencast wrote a video file"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
    sleep 1
    lockdown_dump cast-notify || fail G-LOCKDOWN-SAVE-TO-DISK "accessibility dump for Screencast Failed to Start notification failed"
    showing "$ARTIFACTS/a11y-lockdown-cast-notify.json" "Screencast Failed to Start" ||
        fail G-LOCKDOWN-SAVE-TO-DISK "no 'Screencast Failed to Start' notification"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
    sleep 0.5
    cast_reply="$(gdbus call --session --dest org.gnome.Shell.Screencast \
        --object-path /org/gnome/Shell/Screencast \
        --method org.gnome.Shell.Screencast.Screencast "Screencasts/Locked %d %t" "@a{sv} {}" 2>&1)" &&
        fail G-LOCKDOWN-SAVE-TO-DISK "D-Bus Screencast unexpectedly accepted: $cast_reply"
    case "$cast_reply" in *AccessDenied*) ;; *) fail G-LOCKDOWN-SAVE-TO-DISK "unexpected D-Bus Screencast refusal: $cast_reply" ;; esac
fi
tuna_gsettings_reset org.gnome.desktop.lockdown disable-save-to-disk
sleep 0.5
rm -f "$ARTIFACTS/portal-probe-lockdown-restored.png"
portal_probe lockdown-restored org.gnome.Shell.Screenshot.Screenshot "(false, false, '$ARTIFACTS/portal-probe-lockdown-restored.png')"
if ! { grep -q '^accepted (true, ' "$ARTIFACTS/portal-probe-lockdown-restored.txt" && [ -s "$ARTIFACTS/portal-probe-lockdown-restored.png" ]; }; then
    fail G-LOCKDOWN-SAVE-TO-DISK "portal Screenshot did not recover after resetting disable-save-to-disk: $(cat "$ARTIFACTS/portal-probe-lockdown-restored.txt")"
fi
pass G-LOCKDOWN-SAVE-TO-DISK "disable-save-to-disk keeps screenshots on the clipboard, refuses portal Screenshot and screencasts live, and restores portal Screenshot on reset"

# Monitor confirmed lock transitions over GNOME's public screen-saver API.
gdbus monitor --session --dest org.gnome.ScreenSaver --object-path /org/gnome/ScreenSaver \
    >"$ARTIFACTS/screensaver-signals.log" 2>&1 &
SCREENSAVER_PID=$!
sleep 1
screen_active() {
    gdbus call --session --dest org.gnome.ScreenSaver --object-path /org/gnome/ScreenSaver \
        --method org.gnome.ScreenSaver.GetActive
}
# A manual lock's short lightbox (screenShield.js MANUAL_FADE_TIME) is
# black 600 ms after its curtain lands; input lights it off
# (`_onUserBecameActive`). Wait for it to settle, then move the pointer
# (twice: one of the two is a real motion).
manual_fade_off() {
    cstate '.transitions.manual_fade.phase | IN("landing", "beat", "fading") | not' "manual fade settled" 10 ||
        return 1
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    xdotool mousemove --window "$WID" $((WIDTH / 2 + 1)) $((HEIGHT / 2))
    cstate '(.transitions.manual_fade.value // 0) == 0' "manual lightbox off" 5
}
# The lock screen's lower-left pixel, shot as $1, is the landed lock
# screen ($fade_ref) under black at opacity $2.
manual_fade_pixel() {
    fade_end=$(($(date +%s) + 5))
    while :; do
        scrot -o "$ARTIFACTS/$1.png" >/dev/null
        fade_rgb=$(px "$ARTIFACTS/$1.png" 10 $((HEIGHT - 10)))
        "$PY" "$ROOT/scripts/lib/lock-fade-proof.py" shade "$fade_rgb" "$fade_ref" "$2" && return 0
        [ "$(date +%s)" -ge "$fade_end" ] && return 1
        sleep 0.2
    done
}
# Wait until the lock screen's upper-left, bottom-left and bottom-right
# pixels, left and right of the clock and prompt, below the top bar and
# inside the bottom buttons' 32 px margin, are each within 26 of the given
# "r g b". The background is multiplied by LOCK_BRIGHTNESS (0.65), so a full
# channel reads 166. The tolerance covers a sample's distance from its
# gradient stop and the blur. lock_seen keeps the last read.
lock_colors_near() { # label upper-left bottom-left bottom-right
    lock_shot="$ARTIFACTS/23b-lock-colors-$1.png"
    lock_end=$(($(date +%s) + 20))
    while :; do
        scrot -o "$lock_shot" >/dev/null
        lock_ul=$(px "$lock_shot" 10 80)
        lock_bl=$(px "$lock_shot" 10 $((HEIGHT - 10)))
        lock_br=$(px "$lock_shot" $((WIDTH - 10)) $((HEIGHT - 10)))
        lock_seen="upper-left $lock_ul, bottom-left $lock_bl, bottom-right $lock_br"
        if echo "$lock_ul $lock_bl $lock_br $2 $3 $4" | awk '
            NF != 18 { exit 1 }
            { for (i = 1; i <= 9; i++) { d = $i - $(i + 9); if (d > 26 || d < -26) exit 1 } }'; then
            return 0
        fi
        [ "$(date +%s)" -ge "$lock_end" ] && return 1
        sleep 0.5
    done
}
# G-LOCK-BACKGROUND-COLORS, on the landed lock screen over G-LOCK-BACKGROUND's
# opaque green picture. The desktop's colours are magenta meanwhile: the lock
# screen clears to that, dimmed, until its own background is ready, and it
# must never pass for the lock's colours.
lock_background_colors_gate() {
    wallpaper_colors_save
    lock_colors_save
    tuna_gsettings_set org.gnome.desktop.background color-shading-type solid
    tuna_gsettings_set org.gnome.desktop.background primary-color '#ff00ff'
    tuna_gsettings_set org.gnome.desktop.background secondary-color '#ff00ff'
    # Negative control: an opaque picture hides every colour.
    tuna_gsettings_set org.gnome.desktop.screensaver picture-options zoom
    lock_colors_near picture "0 166 0" "0 166 0" "0 166 0" ||
        fail G-LOCK-BACKGROUND-COLORS "the opaque green lock picture did not paint: $lock_seen"
    tuna_gsettings_set org.gnome.desktop.screensaver color-shading-type horizontal
    tuna_gsettings_set org.gnome.desktop.screensaver primary-color '#ff0000'
    tuna_gsettings_set org.gnome.desktop.screensaver secondary-color '#0000ff'
    # Nothing should change here or below for secondary-color under solid:
    # leave a wrong repaint time to show.
    sleep 2
    lock_colors_near picture-over-colors "0 166 0" "0 166 0" "0 166 0" ||
        fail G-LOCK-BACKGROUND-COLORS "the lock colours showed over an opaque picture: $lock_seen"
    tuna_gsettings_set org.gnome.desktop.screensaver color-shading-type solid
    tuna_gsettings_set org.gnome.desktop.screensaver picture-options none
    lock_colors_near solid "166 0 0" "166 0 0" "166 0 0" ||
        fail G-LOCK-BACKGROUND-COLORS "picture-options none with solid shading did not paint the dimmed primary-color red: $lock_seen"
    tuna_gsettings_set org.gnome.desktop.screensaver secondary-color '#00ffff'
    sleep 2
    lock_colors_near solid-secondary "166 0 0" "166 0 0" "166 0 0" ||
        fail G-LOCK-BACKGROUND-COLORS "secondary-color changed a solid lock background: $lock_seen"
    tuna_gsettings_set org.gnome.desktop.screensaver primary-color '#ffff00'
    lock_colors_near solid-primary "166 166 0" "166 166 0" "166 166 0" ||
        fail G-LOCK-BACKGROUND-COLORS "a live primary-color change did not repaint yellow: $lock_seen"
    tuna_gsettings_set org.gnome.desktop.screensaver primary-color '#ff0000'
    tuna_gsettings_set org.gnome.desktop.screensaver secondary-color '#0000ff'
    tuna_gsettings_set org.gnome.desktop.screensaver color-shading-type horizontal
    lock_colors_near horizontal "166 0 0" "166 0 0" "0 0 166" ||
        fail G-LOCK-BACKGROUND-COLORS "horizontal shading did not run from red on the left to blue on the right: $lock_seen"
    tuna_gsettings_set org.gnome.desktop.screensaver color-shading-type vertical
    lock_colors_near vertical "166 0 0" "0 0 166" "0 0 166" ||
        fail G-LOCK-BACKGROUND-COLORS "vertical shading did not run from red at the top to blue at the bottom: $lock_seen"
    tuna_gsettings_set org.gnome.desktop.screensaver secondary-color '#00ffff'
    lock_colors_near vertical-secondary "166 0 0" "0 166 166" "0 166 166" ||
        fail G-LOCK-BACKGROUND-COLORS "a live secondary-color change did not repaint the gradient's end cyan: $lock_seen"
    lock_colors_restore
    wallpaper_colors_restore
    lock_colors_near restored "0 166 0" "0 166 0" "0 166 0" ||
        fail G-LOCK-BACKGROUND-COLORS "the lock picture did not return with its settings: $lock_seen"
    cstate '.locked' "still locked after the lock background changes" 5 ||
        fail G-LOCK-BACKGROUND-COLORS "the session did not stay locked"
    pass G-LOCK-BACKGROUND-COLORS "org.gnome.desktop.screensaver picture-options none, primary-color, secondary-color and color-shading-type paint dimmed solid, horizontal and vertical lock backgrounds and repaint live, never in the desktop's colours; an opaque picture hides them"
}
screen_active | grep -q false || fail G-SCREENSAVER "screen saver started active"

# A distinct solid background makes the screen-saver URI observable.
ffmpeg -loglevel error -y -f lavfi -i color=c=0x00ff00:s=64x64 -frames:v 1 -threads 1 \
    "$ARTIFACTS/lock café %20.png"
lock_background_uri=$("$PY" -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve().as_uri())' "$ARTIFACTS/lock café %20.png")
printf '%s\n' "$lock_background_uri" > "$ARTIFACTS/lock-background-file-uri.txt"
tuna_gsettings_set org.gnome.desktop.screensaver picture-uri "$lock_background_uri"
sleep 1
# A live, explicitly consented recording must be revoked when lock engages.
if [ -n "$PW_PIDS" ] && command -v gst-launch-1.0 >/dev/null 2>&1; then
    xdotool key Print
    end=$(($(date +%s) + 20))
    until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lock-cast-ready.json" 5 >/dev/null 2>&1 &&
        showing "$ARTIFACTS/a11y-lock-cast-ready.json" "Capture" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.5; done
    showing "$ARTIFACTS/a11y-lock-cast-ready.json" "Capture" || fail G-CAPTURE-LOCK-REVOKE "Print did not open the screenshot UI"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lock-cast-open.json" 20 \
        --press "Record Screen" || fail G-CAPTURE-LOCK-REVOKE "could not request recording"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lock-cast-grant.json" 20 \
        --press "Capture" || fail G-CAPTURE-LOCK-REVOKE "could not grant recording"
    cstate '.capture_streams > 0' "consented recording started" 15 || fail G-CAPTURE-LOCK-REVOKE "recording did not start"
fi
# Scope this regression to the lock journey; polkit has its own entry.
lock_focus_log_start=$(($(wc -l < "$LOG") + 1))
open_power_menu power-menu-3 || fail G-SUSPEND-LOCK "could not reopen the power menu"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-suspend.json" 20 \
    --press "Suspend" || fail G-SUSPEND-LOCK "could not press Suspend"
end=$(($(date +%s) + 10))
until grep -q Suspend "$POWER_LOG" 2>/dev/null || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
grep -q Suspend "$POWER_LOG" || fail G-SUSPEND-LOCK "logind never got Suspend"
# GNOME Shell 51 suspends through org.gnome.SessionManager.Suspend, which
# asks logind SuspendWithFlags(SD_LOGIND_SKIP_INHIBITORS) (#589).
grep -q "^SuspendWithFlags 16 pid=$MANAGER_PID$" "$POWER_LOG" ||
    fail G-SUSPEND-LOCK "Suspend did not reach logind through the session manager: $(cat "$POWER_LOG")"
cstate '.locked' "locked" 10 || fail G-SUSPEND-LOCK "PrepareForSleep did not lock the session"
cstate 'has("pointer_position") and has("pointer_fullscreen_blocked") and .pointer_position == null and .pointer_fullscreen_blocked == null and has("cursor") and .cursor == null' "locked pointer diagnostics redacted" ||
    fail G-POINTER-TRACE-PRIVATE "credential input retained pointer diagnostics"
pass G-POINTER-TRACE-PRIVATE "actual locked scene omits pointer coordinates and fullscreen observations"
"$PY" "$ROOT/scripts/lib/tuna-capture-security-client.py" >"$ARTIFACTS/capture-locked-denial.log" 2>&1 ||
    fail G-CAPTURE-LOCKED "capture accepted while locked"
pass G-CAPTURE-LOCKED "locked session denies all untrusted and forged portal capture requests"
if [ -n "$PORTAL_PIDS" ]; then
    "$PY" "$ROOT/scripts/lib/tuna-portal-capture-client.py" "$ARTIFACTS/portal-locked.png" locked >"$ARTIFACTS/portal-locked.log" 2>&1 &
    PORTAL_CLIENT=$!
    sleep 2
    if [ ! -f "$ARTIFACTS/portal-locked.response.json" ]; then
        "$PY" "$ROOT/scripts/lib/tuna-portal-consent.py" "$ARTIFACTS/a11y-portal-locked.json" grant ||
            fail G-PORTAL-LOCKED "locked portal picker failed"
    fi
    wait "$PORTAL_CLIENT" || fail G-PORTAL-LOCKED "locked frontend accepted: $(tail -3 "$ARTIFACTS/portal-locked.log")"
    [ ! -f "$ARTIFACTS/portal-locked.png" ] || fail G-PORTAL-LOCKED "locked frontend wrote frame"
    pass G-PORTAL-LOCKED "genuine installed portal cannot grant a locked session"
fi
if [ -n "$PW_PIDS" ] && command -v gst-launch-1.0 >/dev/null 2>&1; then
    cstate '.locked and .capture_streams == 0' "locked capture revoked" 2 || fail G-CAPTURE-LOCK-REVOKE "locked session retained capture stream"
    pw-dump >"$ARTIFACTS/pipewire-lock-revoked.json"
    jq -e 'all(.[]; .type != "PipeWire:Interface:Node" or (.info.props["node.name"] // "" | contains("tuna-screen-cast") | not))' "$ARTIFACTS/pipewire-lock-revoked.json" >/dev/null ||
        fail G-CAPTURE-LOCK-REVOKE "locked session left PipeWire capture node"
    pass G-CAPTURE-LOCK-REVOKE "lock revokes active consented recording and removes PipeWire node"
fi
scrot "$ARTIFACTS/23-locked-after-suspend.png" >/dev/null
# The shell locks before sleep as GNOME's `_prepareForSleep` does
# (`lock(true)`): its lightbox may have faded the lock screen to black.
manual_fade_off || fail G-LOCK-BACKGROUND "the suspend lock's lightbox did not light off"
# Wait for asynchronous decode and test the unobscured lower-left pixel.
end=$(($(date +%s) + 15))
while :; do
    scrot -o "$ARTIFACTS/23b-lock-background.png" >/dev/null
    rgb=$(px "$ARTIFACTS/23b-lock-background.png" 10 $((HEIGHT - 10)))
    # shellcheck disable=SC2086 # three RGB channels
    set -- $rgb
    [ "${1:-255}" -lt 20 ] && [ "${2:-0}" -gt 150 ] && [ "${2:-255}" -lt 180 ] && [ "${3:-255}" -lt 20 ] && break
    [ "$(date +%s)" -ge "$end" ] && fail G-LOCK-BACKGROUND "custom screen-saver background not drawn: $rgb"
    sleep 0.3
done
pass G-LOCK-BACKGROUND "picture-uri supplies the blurred, dimmed lock background"
lock_background_colors_gate
pass G-SUSPEND-LOCK "Suspend asks logind, and PrepareForSleep locks the session"
screen_active | grep -q true || fail G-SCREENSAVER "GetActive did not reflect the lock"
xdotool key XF86AudioRaiseVolume
media_volume 0.4800 || fail G-MEDIA-LOCK "volume up did not work while locked"
xdotool key XF86AudioLowerVolume
media_volume 0.4200 || fail G-MEDIA-LOCK "volume down did not work while locked"
cstate '.locked' "still locked after media keys" 5 || fail G-MEDIA-LOCK "media keys unlocked the session"
pass G-MEDIA-LOCK "volume keys work on the lock screen without unlocking"
gdbus call --session --dest org.gnome.ScreenSaver --object-path /org/gnome/ScreenSaver \
    --method org.gnome.ScreenSaver.SetActive false >/dev/null || fail G-SCREENSAVER "SetActive failed"
cstate '.locked' "still locked after SetActive(false)" 5 || fail G-SCREENSAVER "D-Bus unlocked without authentication"
pass G-SCREENSAVER "GetActive reports the compositor lock; SetActive(false) cannot bypass PAM"
# With `scripting` on, the lock still refuses scripts (#2014). Off answers
# Disabled first, so Locked also shows that the key was read.
tuna_gsettings_set org.tuna.shell.strip scripting true
end=$(($(date +%s) + 10))
until strip_locked="$(gdbus call --session --dest org.tuna.Shell.Strip --object-path /org/tuna/Shell/Strip \
    --method org.tuna.Shell.Strip1.GetLayout 2>&1)"; case $strip_locked in *org.tuna.Shell.Strip.Error.Locked*) true ;; *) false ;; esac; do
    [ "$(date +%s)" -lt "$end" ] ||
        fail G-SCROLL-SCRIPTING-LOCKED "GetLayout on the lock screen answered $strip_locked, not Locked"
    sleep 0.2
done
tuna_gsettings_reset org.tuna.shell.strip scripting
pass G-SCROLL-SCRIPTING-LOCKED "org.tuna.Shell.Strip answers Locked on the lock screen with scripting on"

# Lock-screen power rows (gnome-shell 51 systemActions.js, #365): Suspend
# always, Restart… and Power Off… with org.gnome.desktop.screensaver
# restart-enabled. Drawn inside the lock surface: the compositor shows only
# lock surfaces while locked. Still locked here.
lockpow_dump() {
    lockpow_name=$1
    shift
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-lock-power-$lockpow_name.json" 20 "$@"
}
lockpow_suspend_only='any(.[]; .showing and .name == "Suspend") and (any(.[]; .showing and (.name == "Restart…" or .name == "Power Off…")) | not)'
lockpow_all_rows='any(.[]; .showing and .name == "Suspend") and any(.[]; .showing and .name == "Restart…") and any(.[]; .showing and .name == "Power Off…")'
lockpow_no_rows='any(.[]; .showing and (.name == "Suspend" or .name == "Restart…" or .name == "Power Off…")) | not'
# $1 tag, $2 the rows expected: open the rows, check them, close them by Escape.
lockpow_rows() {
    lockpow_dump "$1-power" --press "Power" || fail G-LOCK-POWER-MENU "$1: could not press Power"
    end_dump_until "lock-power-$1-rows" "$2" 10 || fail G-LOCK-POWER-MENU "$1: the power rows are wrong"
    xdotool key Escape
    end_dump_until "lock-power-$1-esc" "$lockpow_no_rows" 5 ||
        fail G-LOCK-POWER-MENU "$1: Escape left the power rows showing"
    cstate '.locked' "locked after Escape" 5 || fail G-LOCK-POWER-MENU "$1: Escape unlocked the session"
}
lockpow_log_lines=$(wc -l <"$POWER_LOG")
end_dump_until lock-power-default 'any(.[]; .showing and .name == "Power")' 10 ||
    fail G-LOCK-POWER-MENU "no Power toggle with restart-enabled at its default"
jq -e "$lockpow_no_rows" "$ARTIFACTS/a11y-lock-power-default.json" >/dev/null ||
    fail G-LOCK-POWER-MENU "the rows were open before Power was pressed"
lockpow_dump default-power --press "Power" || fail G-LOCK-POWER-MENU "could not press Power on the lock screen"
end_dump_until lock-power-default-rows "$lockpow_suspend_only" 10 ||
    fail G-LOCK-POWER-MENU "with restart-enabled at its default the rows are not Suspend alone"
lockpow_dump suspend --press "Suspend" || fail G-LOCK-POWER-MENU "could not press Suspend"
end=$(($(date +%s) + 10))
until tail -n +$((lockpow_log_lines + 1)) "$POWER_LOG" | grep -q "^SuspendWithFlags 16 pid=$MANAGER_PID$"; do
    [ "$(date +%s)" -le "$end" ] ||
        fail G-LOCK-POWER-MENU "Suspend did not reach logind: $(tail -n +$((lockpow_log_lines + 1)) "$POWER_LOG")"
    sleep 0.3
done
end_dump_until lock-power-suspended "$lockpow_no_rows" 5 ||
    fail G-LOCK-POWER-MENU "Suspend left the power rows showing"
sleep 1
lockpow_dump suspend-after || fail G-LOCK-POWER-MENU "accessibility dump failed"
jq -e 'any(.[]; .showing and (.name | test("automatically in"))) | not' "$ARTIFACTS/a11y-lock-power-suspend-after.json" >/dev/null ||
    fail G-LOCK-POWER-MENU "Suspend showed a confirmation"
cstate '.locked' "locked after Suspend" 5 || fail G-LOCK-POWER-MENU "Suspend unlocked the session"
lockpow_log_lines=$(wc -l <"$POWER_LOG")
# The schema setup overlays GNOME 51's restart-enabled onto older hosts,
# so this gate runs everywhere instead of skipping where the key is absent.
tuna_gsettings_set org.gnome.desktop.screensaver restart-enabled true
lockpow_dump open --press "Power" || fail G-LOCK-POWER-MENU "could not press Power on the lock screen"
end_dump_until lock-power-open "$lockpow_all_rows" 10 ||
    fail G-LOCK-POWER-MENU "restart-enabled true did not show Suspend, Restart… and Power Off… on the lock screen"
scrot "$ARTIFACTS/23c-lock-power-rows.png" >/dev/null
xdotool key Escape
end_dump_until lock-power-esc "$lockpow_no_rows" 5 ||
    fail G-LOCK-POWER-MENU "Escape left the power rows showing"
cstate '.locked' "locked after Escape" 5 || fail G-LOCK-POWER-MENU "Escape unlocked the session"
lockpow_dump reopen --press "Power" || fail G-LOCK-POWER-MENU "could not reopen the power rows"
end_dump_until lock-power-reopen 'any(.[]; .showing and .name == "Restart…")' 5 ||
    fail G-LOCK-POWER-MENU "the power rows did not reopen"
lockpow_dump restart --press "Restart…" || fail G-LOCK-POWER-MENU "could not press Restart…"
# PowerUi::activate calls SessionManager.Reboot over D-Bus; the lock card opens
# only when EndSessionDialog.Open returns.
end_dump_until lock-power-restart 'any(.[]; .showing and (.name | test("will restart automatically in")))' 10 ||
    fail G-LOCK-POWER-MENU "Restart… showed no confirmation on the lock screen"
scrot "$ARTIFACTS/23d-lock-power-confirm.png" >/dev/null
# $1 tag, $2 row, $3 the countdown's verb phrase: open the confirmation.
lockpow_open() {
    lockpow_dump "$1-power" --press "Power" || fail G-LOCK-POWER-MENU "$1: could not reopen the power rows"
    end_dump_until "lock-power-$1-rows" "any(.[]; .showing and .name == \"$2\")" 5 ||
        fail G-LOCK-POWER-MENU "$1: the power rows did not reopen"
    lockpow_dump "$1-row" --press "$2" || fail G-LOCK-POWER-MENU "$1: could not press $2"
    end_dump_until "lock-power-$1-card" "any(.[]; .showing and (.name | test(\"$3 automatically in\")))" 10 ||
        fail G-LOCK-POWER-MENU "$1: $2 showed no '$3' confirmation on the lock screen"
}
# $1 tag, $2 what closed it: the confirmation is gone, still locked.
lockpow_closed() {
    end_dump_until "lock-power-$1-closed" '(any(.[]; .showing and (.name | test("automatically in"))) | not)' 5 ||
        fail G-LOCK-POWER-MENU "$2 left the confirmation up"
    cstate '.locked' "locked after $2" 5 || fail G-LOCK-POWER-MENU "$2 unlocked the session"
}
# $1 tag, $2 what closed it: and logind was asked for nothing.
lockpow_cancelled() {
    lockpow_closed "$1" "$2"
    sleep 1
    [ "$(wc -l <"$POWER_LOG")" -eq "$lockpow_log_lines" ] ||
        fail G-LOCK-POWER-MENU "$2 still reached logind: $(tail -n +$((lockpow_log_lines + 1)) "$POWER_LOG")"
}
# $1 tag, $2 what confirmed, $3 the logind method the manager must call.
lockpow_confirmed() {
    end=$(($(date +%s) + 10))
    until tail -n +$((lockpow_log_lines + 1)) "$POWER_LOG" | grep -q "^$3 True pid=$MANAGER_PID$"; do
        [ "$(date +%s)" -le "$end" ] ||
            fail G-LOCK-POWER-MENU "$2 did not have the session manager ask logind for $3: $(tail -n +$((lockpow_log_lines + 1)) "$POWER_LOG")"
        sleep 0.3
    done
    lockpow_closed "$1" "$2"
    lockpow_log_lines=$(wc -l <"$POWER_LOG")
}
lockpow_lifts() { grep -c 'unlock-dialog ease to=prompt' "$LOG" || true; }
# The card is modal: a click beside it, the wheel and a letter do not lift the
# curtain, and Return is Cancel's, which holds the focus.
lockpow_lifted=$(lockpow_lifts)
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1 click 5
xdotool key a
sleep 1
end_dump_until lock-power-modal 'any(.[]; .showing and (.name | test("automatically in")))' 5 ||
    fail G-LOCK-POWER-MENU "input beside the confirmation closed it"
xdotool key Return
lockpow_cancelled return "Return on the focused Cancel"
[ "$(lockpow_lifts)" = "$lockpow_lifted" ] ||
    fail G-LOCK-POWER-MENU "input while the confirmation was open lifted the curtain"
lockpow_open cancel "Restart…" "will restart"
lockpow_dump cancel --press "Cancel" || fail G-LOCK-POWER-MENU "could not press Cancel"
lockpow_cancelled cancel "Cancel"
lockpow_open escape "Restart…" "will restart"
xdotool key Escape
lockpow_cancelled escape "Escape"
# Tab reaches the confirm button; each action confirms as itself.
lockpow_open keyboard "Restart…" "will restart"
xdotool key Tab
sleep 0.3
xdotool key Return
lockpow_confirmed keyboard "Tab and Return" Reboot
lockpow_open poweroff "Power Off…" "will power off"
lockpow_dump poweroff --press "Power Off" || fail G-LOCK-POWER-MENU "could not confirm Power Off"
lockpow_confirmed poweroff "Power Off" PowerOff
# A newer Open takes the card away though it is then refused: gnome-software
# holds GetState while disable-log-out engages, so nothing replaces the card.
echo none >"$SOFTWARE_STATE"
: >"$SOFTWARE_DELAY"
software_start || fail G-LOCK-POWER-MENU "the gnome-software stub did not start"
end_direct Open 2 0 60 '[]' >/dev/null || fail G-LOCK-POWER-MENU "Restart's Open failed while locked"
end_dump_until lock-power-superseded 'any(.[]; .showing and (.name | test("will restart automatically in")))' 5 ||
    fail G-LOCK-POWER-MENU "Restart's Open showed no confirmation on the lock screen"
echo 'GetState 3000' >"$SOFTWARE_DELAY"
trace_mark=$(grep -c '^GetState$' "$SOFTWARE_TRACE")
end_direct Open 1 0 60 '[]' >"$ARTIFACTS/lock-power-refused-open.log" 2>&1 &
END_OPEN_PID=$!
software_received GetState "$trace_mark" || fail G-LOCK-POWER-MENU "the newer Open never reached GetState"
tuna_gsettings_set org.gnome.desktop.lockdown disable-log-out true
if wait "$END_OPEN_PID"; then fail G-LOCK-POWER-MENU "Open succeeded with disable-log-out"; fi
grep -q AccessDenied "$ARTIFACTS/lock-power-refused-open.log" ||
    fail G-LOCK-POWER-MENU "Open was not refused by policy: $(cat "$ARTIFACTS/lock-power-refused-open.log")"
lockpow_cancelled refused "a newer Open that was refused"
: >"$SOFTWARE_DELAY"
kill "$SOFTWARE_PID" 2>/dev/null || true
tuna_gsettings_reset org.gnome.desktop.lockdown disable-log-out
lockpow_rows allowed "$lockpow_all_rows"
# disable-log-out hides Restart… and Power Off… live, never Suspend.
tuna_gsettings_set org.gnome.desktop.lockdown disable-log-out true
sleep 1.5
lockpow_rows lockdown "$lockpow_suspend_only"
tuna_gsettings_reset org.gnome.desktop.lockdown disable-log-out
tuna_gsettings_reset org.gnome.desktop.screensaver restart-enabled
sleep 1.5
lockpow_rows restored "$lockpow_suspend_only"
pass G-LOCK-POWER-MENU "the lock screen offers Suspend at the default, which reaches logind with the session still locked and no confirmation; restart-enabled adds Restart… and Power Off… live; the rows open and Escape closes them; each shows its own lock-surface countdown; the card is modal and Return, Cancel and Escape dismiss it without reaching logind; a newer Open takes it away even when policy then refuses that Open; Tab and Return confirm Restart and Power Off confirms itself, through the session manager to logind; disable-log-out leaves only Suspend, and resetting restart-enabled does too"

# GNOME's lock screen (ext-session-lock): a click lifts the curtain, a
# wrong password is refused and the session stays locked, the right one
# unlocks it and the windows come back.
if [ -n "$PAM_ON" ]; then
    sleep 1
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1
    sleep 1
    scrot "$ARTIFACTS/24-unlock-prompt.png" >/dev/null
    # disable-show-password: on the real lock screen's Password entry, the
    # peek icon reveals typed text until disable-show-password engages live
    # (which hides the icon and re-masks the text), then restores the icon.
    peek_probe() {
        # Keep the dump's "N nodes" stdout out of the captured probe line:
        # peek_before/shown/locked/restored are parsed with IFS='|' read,
        # which reads only the first line, so the dump line would shadow
        # the role|showing|cx|cy|label line and fail the label check even
        # though the observation itself is correct.
        lockdown_dump "peek-$1" >/dev/null || return 1
        "$PY" -c '
import json, sys
nodes = json.load(open(sys.argv[1]))
in_lock, lock_depth, pw_depth = False, None, None
# GtkPasswordEntry is itself the text node: it always reports role
# "password text", revealed or not, and has no text descendant. The
# entry node'"'"'s own role is the masked signal; the reveal is the peek
# control'"'"'s label flipping "Show Text" -> "Hide Text" on click.
text_role, peek_showing, peek_bounds, peek_label = "none", False, None, "none"
for n in nodes:
    d, role, name, desc = n.get("depth", 0), n.get("role", ""), n.get("name", ""), n.get("description", "")
    if d == 1:
        in_lock = (name == "Lock Screen")
        lock_depth = d if in_lock else None
        pw_depth = None
        continue
    if not in_lock:
        continue
    if pw_depth is None:
        if name == "Password" and n.get("showing"):
            pw_depth = d
            text_role = role
        continue
    if d <= pw_depth:
        pw_depth = None
        continue
    label = f"{name} {desc}".lower()
    if ("show text" in label or "show password" in label or
            "hide text" in label or "hide password" in label or
            (role in ("image", "icon", "toggle button", "push button") and "caps lock" not in label)):
        peek_showing = bool(n.get("showing"))
        peek_bounds = n.get("bounds")
        peek_label = label.strip() or "none"
cx, cy = (0, 0)
if isinstance(peek_bounds, list) and len(peek_bounds) == 4 and peek_bounds[2] > 0 and peek_bounds[3] > 0:
    cx = peek_bounds[0] + peek_bounds[2] // 2
    cy = peek_bounds[1] + peek_bounds[3] // 2
print(f"{text_role}|{1 if peek_showing else 0}|{cx}|{cy}|{peek_label}")
' "$ARTIFACTS/a11y-lockdown-peek-$1.json"
    }
    xdotool type --delay 30 "secret"
    sleep 0.3
    peek_before="$(peek_probe before)" || fail G-LOCKDOWN-SHOW-PASSWORD "accessibility dump of lock prompt failed"
    IFS='|' read -r peek_role peek_vis peek_cx peek_cy peek_label <<EOF
$peek_before
EOF
    case "$peek_label" in *"show text"*) ;; *) fail G-LOCKDOWN-SHOW-PASSWORD "lock prompt peek icon lacked its Show Text label: $peek_before" ;; esac
    if [ "$peek_role" != "password text" ] || [ "$peek_vis" != "1" ] || [ "$peek_cx" -le 0 ] || [ "$peek_cy" -le 0 ]; then
        fail G-LOCKDOWN-SHOW-PASSWORD "lock prompt Password entry lacked a showing peek icon: $peek_before"
    fi
    xdotool mousemove --window "$WID" "$peek_cx" "$peek_cy" click 1
    sleep 0.5
    peek_shown="$(peek_probe shown)" || fail G-LOCKDOWN-SHOW-PASSWORD "accessibility dump after peek click failed"
    IFS='|' read -r peek_role peek_vis peek_cx peek_cy peek_label <<EOF
$peek_shown
EOF
    case "$peek_label" in *"hide text"*) ;; *) fail G-LOCKDOWN-SHOW-PASSWORD "clicking the peek icon did not reveal the password (peek label did not flip to Hide Text): $peek_shown" ;; esac
    if [ "$peek_role" != "password text" ] || [ "$peek_vis" != "1" ] || [ "$peek_cx" -le 0 ] || [ "$peek_cy" -le 0 ]; then
        fail G-LOCKDOWN-SHOW-PASSWORD "peek icon vanished after revealing the password: $peek_shown"
    fi
    tuna_gsettings_set org.gnome.desktop.lockdown disable-show-password true
    sleep 1
    peek_locked="$(peek_probe locked)" || fail G-LOCKDOWN-SHOW-PASSWORD "accessibility dump under disable-show-password failed"
    case "$peek_locked" in "password text|0|"*) ;; *) fail G-LOCKDOWN-SHOW-PASSWORD "disable-show-password did not hide peek icon and re-mask text: $peek_locked" ;; esac
    xdotool mousemove --window "$WID" "$peek_cx" "$peek_cy" click 1
    sleep 0.5
    peek_blocked="$(peek_probe blocked)" || fail G-LOCKDOWN-SHOW-PASSWORD "accessibility dump after denied peek click failed"
    case "$peek_blocked" in "password text|0|"*) ;; *) fail G-LOCKDOWN-SHOW-PASSWORD "password revealed while disable-show-password was true: $peek_blocked" ;; esac
    tuna_gsettings_reset org.gnome.desktop.lockdown disable-show-password
    sleep 1
    peek_restored="$(peek_probe restored)" || fail G-LOCKDOWN-SHOW-PASSWORD "accessibility dump after reset failed"
    IFS='|' read -r peek_role peek_vis peek_cx peek_cy peek_label <<EOF
$peek_restored
EOF
    case "$peek_label" in *"show text"*) ;; *) fail G-LOCKDOWN-SHOW-PASSWORD "resetting disable-show-password did not restore the peek icon's Show Text label: $peek_restored" ;; esac
    case "$peek_restored" in "password text|1|"*) ;; *) fail G-LOCKDOWN-SHOW-PASSWORD "resetting disable-show-password did not restore masked peek icon: $peek_restored" ;; esac
    xdotool key ctrl+a BackSpace
    sleep 0.3
    pass G-LOCKDOWN-SHOW-PASSWORD "disable-show-password hides the lock-screen peek icon and re-masks revealed text live, then restores the icon"
    xdotool type --delay 30 "not-the-password"
    # Keypad Enter uses the same fail-closed submission as Return.
    xdotool key KP_Enter
    sleep 2
    cstate '.locked' "still locked after a wrong password" 5 ||
        fail G-UNLOCK "a wrong password unlocked the session"
    scrot "$ARTIFACTS/25-unlock-denied.png" >/dev/null
    xdotool type --delay 30 "$UNLOCK_PASSWORD"
    xdotool key Return
    cstate '(.locked | not) and (.windows | length) > 0' "unlocked" 15 ||
        fail G-UNLOCK "the right password did not unlock the session"
    scrot "$ARTIFACTS/26-unlocked.png" >/dev/null
    pass G-UNLOCK "a wrong password is refused, the right one unlocks through PAM"
    sleep 0.5
    screen_active | grep -q false || fail G-LOCK-KEY "GetActive stayed locked after authentication"
    curtain_started=$(tval lock_curtain started)
    curtain_frames=$(tval lock_curtain animated_frames)
    # GNOME's curtain on the frozen animation clock: it lowers over
    # 250 ms once the lock surface maps; the session stays hidden.
    anim_clock 0
    cstate '.animation_clock_manual' "frozen lock clock" ||
        fail G-LOCK-SLIDE "the clock file did not freeze animation time"
    xdotool key super+l
    cstate '.locked' "Super+L locked" 10 || fail G-LOCK-KEY "Super+L did not lock"
    cstate ".locked and .transitions.lock_curtain.started > $curtain_started" "curtain lowering" 10 ||
        fail G-LOCK-SLIDE "the lock curtain did not start lowering"
    tvalue lock_curtain 1 || fail G-LOCK-SLIDE "the curtain did not start off the top of the screen"
    anim_clock 125
    tvalue lock_curtain 0.25 || fail G-LOCK-SLIDE "the curtain was not at ease-out-quad 75% down 125 ms in"
    scrot "$ARTIFACTS/25a-lock-curtain-125ms.png" >/dev/null
    # gnome-shell sets the screen saver active only once the curtain has
    # landed (`_lockScreenShown`): gnome-settings-daemon blanks the
    # screen on ActiveChanged(true), which mid-slide froze the curtain.
    screen_active | grep -q false ||
        fail G-LOCK-SLIDE "the screen saver went active before the curtain landed"
    anim_clock 250
    tsettled lock_curtain "$curtain_started" "$curtain_frames" ||
        fail G-LOCK-SLIDE "the lock curtain did not lower and settle"
    tvalue lock_curtain 0 || fail G-LOCK-SLIDE "the settled curtain does not cover the screen"
    cstate '.locked' "still locked after the curtain" 2 || fail G-LOCK-SLIDE "the curtain unlocked the session"
    curtain_started=$(tval lock_curtain started)
    curtain_frames=$(tval lock_curtain animated_frames)
    # A manual lock (screenShield.js `lock(true)`, MANUAL_FADE_TIME): the
    # landed curtain takes a 300 ms beat, then the short lightbox eases
    # the lock screen to black over 300 ms (ease-out quad), and only then
    # does the screen saver go active. The session was locked throughout.
    cstate '.transitions.manual_fade.phase == "beat" and .transitions.manual_fade.value == 0' "manual lock beat" 5 ||
        fail G-LOCK-MANUAL-FADE "Super+L's landed curtain did not start the beat"
    fade_started=$(tval manual_fade started)
    scrot -o "$ARTIFACTS/25c-manual-fade-landed.png" >/dev/null
    fade_ref=$(px "$ARTIFACTS/25c-manual-fade-landed.png" 10 $((HEIGHT - 10)))
    anim_clock 549
    cstate '.transitions.manual_fade.phase == "beat" and .transitions.manual_fade.value == 0' "still the beat" 5 ||
        fail G-LOCK-MANUAL-FADE "the lock screen darkened during the 300 ms beat"
    screen_active | grep -q false ||
        fail G-LOCK-MANUAL-FADE "the screen saver went active during the beat"
    anim_clock 550
    cstate ".transitions.manual_fade.phase == \"fading\" and .transitions.manual_fade.started > $fade_started" "fade begun" 5 ||
        fail G-LOCK-MANUAL-FADE "the fade did not begin 300 ms after the curtain landed"
    anim_clock 700
    tvalue manual_fade "$("$PY" "$ROOT/scripts/lib/lock-fade-proof.py" alpha 450)" ||
        fail G-LOCK-MANUAL-FADE "150 ms into the fade the lightbox was not at ease-out quad 75%"
    manual_fade_pixel 25d-manual-fade-150ms 0.75 ||
        fail G-LOCK-MANUAL-FADE "150 ms into the fade the lock screen was not 75% black"
    cstate '.locked' "locked under the fade" 2 || fail G-LOCK-MANUAL-FADE "the fade unlocked the session"
    screen_active | grep -q false ||
        fail G-LOCK-MANUAL-FADE "the screen saver went active before the fade ended"
    anim_clock 850
    cstate '.transitions.manual_fade.phase == "lit" and .transitions.manual_fade.value == 1' "black" 5 ||
        fail G-LOCK-MANUAL-FADE "the lightbox was not black 300 ms into the fade"
    manual_fade_pixel 25e-manual-fade-black 1 ||
        fail G-LOCK-MANUAL-FADE "the faded lock screen is not black"
    sleep 0.5
    screen_active | grep -q true || fail G-LOCK-KEY "GetActive missed Super+L"
    # Input lights it off at once (`_onUserBecameActive`); the shield
    # stays active and locked.
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    cstate '.transitions.manual_fade.phase == "off" and .transitions.manual_fade.value == 0 and .locked' "lightbox off" 5 ||
        fail G-LOCK-MANUAL-FADE "pointer motion did not light the lightbox off"
    manual_fade_pixel 25f-manual-fade-off 0 ||
        fail G-LOCK-MANUAL-FADE "the lit-off lock screen is not the landed one"
    screen_active | grep -q true || fail G-LOCK-MANUAL-FADE "lighting off deactivated the screen saver"
    # The lock screen shows the pointer once it is up (#1879).
    cstate '.locked and .pointer_drawn' "pointer drawn on the lock screen" 5 ||
        fail G-LOCK-POINTER "the pointer was not drawn on the lock screen"
    pass G-LOCK-POINTER "the locked session draws the pointer over the lock screen"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1
    sleep 1
    xdotool type --delay 30 "$UNLOCK_PASSWORD"
    xdotool key Return
    cstate '(.locked | not)' "shortcut lock unlocked through PAM" 15 || fail G-LOCK-KEY "shortcut lock did not unlock"
    # Only after PAM: the curtain lifts off the session over 250 ms, from
    # the frozen clock where the unlock happened (850 ms after the lock
    # landed, once the manual lock's fade has run its course).
    cstate ".transitions.lock_curtain.started > $curtain_started" "curtain lifting" 10 ||
        fail G-LOCK-SLIDE "the curtain did not start lifting after unlocking"
    tvalue lock_curtain 0 || fail G-LOCK-SLIDE "the lift did not start from the covering curtain"
    anim_clock 975
    tvalue lock_curtain 0.75 || fail G-LOCK-SLIDE "the curtain was not at ease-out-quad 75% up 125 ms into the lift"
    scrot "$ARTIFACTS/25b-unlock-curtain-125ms.png" >/dev/null
    anim_clock 1100
    tsettled lock_curtain "$curtain_started" "$curtain_frames" ||
        fail G-LOCK-SLIDE "the curtain did not lift and settle after unlocking"
    cstate '.transitions.lock_curtain.value == null' "curtain gone" 5 ||
        fail G-LOCK-SLIDE "the lifted curtain is still drawn"
    real_clock || fail G-LOCK-SLIDE "removing the clock file did not resume real time"
    sleep 0.5
    grep -q 'ActiveChanged.*true' "$ARTIFACTS/screensaver-signals.log" || fail G-LOCK-KEY "no active signal"
    grep -q 'ActiveChanged.*false' "$ARTIFACTS/screensaver-signals.log" || fail G-LOCK-KEY "no inactive signal"
    # gnome-settings-daemon unblanks only on input or WakeUpScreen, which
    # gnome-shell's `_continueDeactivate` emits on every unlock before the
    # screen saver goes inactive: `loginctl unlock-session` after the blank
    # otherwise left the unlocked session dark (marlin-vm V-ORCA-ACTIVATION).
    wake_line=$(grep -n 'WakeUpScreen' "$ARTIFACTS/screensaver-signals.log" | tail -1 | cut -d: -f1)
    inactive_line=$(grep -n 'ActiveChanged.*false' "$ARTIFACTS/screensaver-signals.log" | tail -1 | cut -d: -f1)
    if [ -z "$wake_line" ] || [ "$wake_line" -gt "$inactive_line" ]; then
        fail G-LOCK-KEY "the unlock did not emit WakeUpScreen before ActiveChanged(false)"
    fi
    pass G-LOCK-KEY "Super+L locks; PAM unlocks; ActiveChanged publishes both transitions; the unlock wakes the screen first"
    # With animations off the curtain moves at once, both ways.
    tuna_gsettings_set org.gnome.desktop.interface enable-animations false
    cstate '(.animations_enabled | not)' "still curtain" ||
        fail G-LOCK-SLIDE "enable-animations false did not reach the compositor"
    curtain_started=$(tval lock_curtain started)
    curtain_frames=$(tval lock_curtain animated_frames)
    # Freeze only the animation clock so a genuine rendered Ctrl ripple
    # remains in flight until the real D-Bus lock. No synthetic frames/time.
    anim_clock 20000
    cstate '.animation_clock_manual and (.locked | not)' "locate privacy clock" ||
        fail G-POINTER-TRACE-PRIVATE "could not freeze the unlocked animation clock"
    tuna_gsettings_set org.gnome.desktop.interface locate-pointer true
    cstate '.cursor.locate_pointer.enabled' "locate privacy enabled" ||
        fail G-POINTER-TRACE-PRIVATE "locate-pointer did not enable"
    locate_lock_frames=$(jq '.cursor.locate_pointer.frames' "$CSTATE")
    xdotool key Control_L
    cstate ".cursor.locate_pointer.active and .cursor.locate_pointer.at != null and .cursor.locate_pointer.frames > $locate_lock_frames" "rendered ripple before D-Bus lock" ||
        fail G-POINTER-TRACE-PRIVATE "no actual active rendered ripple before locking"
    snapshot_state "$CSTATE" "$ARTIFACTS/locate-before-dbus-lock.json"
    # Lock returns once the screen saver is active: after the manual
    # lock's beat, which the frozen clock holds.
    gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/ScreenSaver \
        --method org.gnome.ScreenSaver.Lock >"$ARTIFACTS/dbus-lock-reply.log" 2>&1 &
    dbus_lock_pid=$!
    cstate '.locked' "D-Bus locked" 5 || fail G-DBUS-LOCK "D-Bus Lock did not lock"
    tsettled lock_curtain "$curtain_started" "$curtain_frames" same ||
        fail G-LOCK-SLIDE "with animations off the curtain did not lower at once"
    # The beat is a GLib timeout, not an animation: it stays with
    # animations off, and the fade after it is instant.
    cstate '.transitions.manual_fade.phase == "beat" and .transitions.manual_fade.value == 0' "D-Bus lock beat" 5 ||
        fail G-LOCK-MANUAL-FADE "with animations off the D-Bus lock did not take its beat"
    anim_clock 20300
    cstate '.transitions.manual_fade.phase == "lit" and .transitions.manual_fade.value == 1' "black at once" 5 ||
        fail G-LOCK-MANUAL-FADE "with animations off the lightbox was not black at once after the beat"
    wait "$dbus_lock_pid" || fail G-DBUS-LOCK "D-Bus Lock failed: $(cat "$ARTIFACTS/dbus-lock-reply.log")"
    curtain_started=$(tval lock_curtain started)
    cstate '.locked and .animation_clock_manual and has("cursor") and .cursor == null and .pointer_position == null and .pointer_fullscreen_blocked == null' "D-Bus lock redacts active ripple" ||
        fail G-POINTER-TRACE-PRIVATE "D-Bus lock retained cursor activity or pointer coordinates"
    snapshot_state "$CSTATE" "$ARTIFACTS/locate-dbus-locked-private.json"
    rm -f "$TUNA_ANIMATION_CLOCK"
    cstate '.locked and (.animation_clock_manual | not)' "locked real clock restored" ||
        fail G-POINTER-TRACE-PRIVATE "animation proof clock remained active"

    # The first printable key lifts the curtain and becomes exactly one
    # password character. Do not click, clear, or replace the entry here:
    # PAM acceptance proves the wake key was neither lost nor inserted twice.
    sleep 0.5
    first_password_char=${UNLOCK_PASSWORD%"${UNLOCK_PASSWORD#?}"}
    xdotool type --delay 30 "$first_password_char"
    sleep 0.3
    xdotool type --delay 30 "${UNLOCK_PASSWORD#?}"
    xdotool key Return
    cstate '(.locked | not)' "first-printable lock wake authenticated through PAM" 15 ||
        fail G-LOCK-FIRST-PRINTABLE "first wake character was lost, duplicated, or could not authenticate"
    tsettled lock_curtain "$curtain_started" "$curtain_frames" same ||
        fail G-LOCK-SLIDE "with animations off the curtain did not lift at once"
    tuna_gsettings_set org.gnome.desktop.interface enable-animations true
    cstate '.motion_policy == "full"' "curtain motion restored" ||
        fail G-LOCK-SLIDE "enable-animations true did not reach the compositor"
    pass G-LOCK-FIRST-PRINTABLE "a printable wake key becomes exactly one password character and PAM unlocks"
    cstate '(.locked | not) and (.cursor.locate_pointer.active | not) and .cursor.locate_pointer.at == null and .cursor.locate_pointer.count == 0 and .cursor.locate_pointer.frames == 0' "unlock retains no prior ripple" ||
        fail G-POINTER-TRACE-PRIVATE "unlock resurrected pre-lock cursor activity/history"
    snapshot_state "$CSTATE" "$ARTIFACTS/locate-after-dbus-unlock.json"
    tuna_gsettings_set org.gnome.desktop.interface locate-pointer false
    pass G-POINTER-TRACE-PRIVATE "D-Bus lock during an actual rendered frozen-clock ripple redacts cursor diagnostics; unlock retains no activity/history"
    lock_with_menu_gate
    # An open end-session dialog follows the lock (#365): from its overlay
    # window to the lock screen's card and, unlocked through PAM with the card
    # up, back to the overlay, so its countdown is never out of sight.
    # Without restart-enabled the lock screen neither shows nor takes an
    # answer to it.
    lockpow_overlay='any((.layers // [])[]; .namespace == "tuna-shell-end-session")'
    lockpow_countdown='any(.[]; .showing and (.name | test("will restart automatically in")))'
    lockpow_log_lines=$(wc -l <"$POWER_LOG")
    # Answered once the dialog is: in the background until then.
    lockpow_reboot() {
        gdbus call --session --timeout 120 --dest org.gnome.SessionManager --object-path /org/gnome/SessionManager \
            --method org.gnome.SessionManager.Reboot >"$ARTIFACTS/lock-power-$1-reboot.log" 2>&1 &
        lockpow_reboot_pid=$!
    }
    tuna_gsettings_set org.gnome.desktop.screensaver restart-enabled false
    lockpow_reboot overlay
    cstate "$lockpow_overlay" "end-session overlay" 10 ||
        fail G-LOCK-POWER-UNLOCK "Reboot opened no dialog: $(cat "$ARTIFACTS/lock-power-overlay-reboot.log")"
    gdbus call --session --timeout 60 --dest org.gnome.Shell --object-path /org/gnome/ScreenSaver \
        --method org.gnome.ScreenSaver.Lock >"$ARTIFACTS/lock-power-lock.log" 2>&1 &
    lockpow_lock_pid=$!
    cstate ".locked and ($lockpow_overlay | not)" "locked over the dialog" 10 ||
        fail G-LOCK-POWER-UNLOCK "the overlay dialog stayed behind the lock screen"
    sleep 2
    end_dump_until lock-power-withheld "$lockpow_countdown | not" 5 ||
        fail G-LOCK-POWER-UNLOCK "the lock screen shows a Restart dialog without restart-enabled"
    tuna_gsettings_set org.gnome.desktop.screensaver restart-enabled true
    end_dump_until lock-power-moved "$lockpow_countdown" 5 ||
        fail G-LOCK-POWER-UNLOCK "the open dialog did not move to the lock screen"
    wait "$lockpow_lock_pid" || fail G-LOCK-POWER-UNLOCK "Lock failed: $(cat "$ARTIFACTS/lock-power-lock.log")"
    manual_fade_off || fail G-LOCK-POWER-UNLOCK "the lock's lightbox did not light off"
    xdotool key Escape
    end_dump_until lock-power-moved-closed "$lockpow_countdown | not" 5 ||
        fail G-LOCK-POWER-UNLOCK "Escape left the moved dialog up"
    wait "$lockpow_reboot_pid" || true
    # The card is modal, so the password is typed first and submitted by
    # assistive technology once the card is up.
    first_password_char=${UNLOCK_PASSWORD%"${UNLOCK_PASSWORD#?}"}
    xdotool type --delay 30 "$first_password_char"
    sleep 0.5
    xdotool type --delay 30 "${UNLOCK_PASSWORD#?}"
    lockpow_reboot card
    end_dump_until lock-power-before-unlock "$lockpow_countdown" 10 ||
        fail G-LOCK-POWER-UNLOCK "Reboot showed no confirmation on the lock screen"
    cstate ".locked and ($lockpow_overlay | not)" "card, no overlay" 5 ||
        fail G-LOCK-POWER-UNLOCK "the locked session opened the overlay dialog"
    lockpow_dump submit --press "Submit" || fail G-LOCK-POWER-UNLOCK "could not submit the password"
    cstate "(.locked | not) and ($lockpow_overlay)" "unlocked with the dialog on its overlay" 15 ||
        fail G-LOCK-POWER-UNLOCK "unlocking through PAM with the confirmation up left no dialog on screen"
    end_dump_until lock-power-after-unlock "$lockpow_countdown" 5 ||
        fail G-LOCK-POWER-UNLOCK "the dialog shows no countdown after the unlock"
    scrot "$ARTIFACTS/23e-lock-power-unlocked.png" >/dev/null
    lockpow_dump unlocked-cancel --press "Cancel" || fail G-LOCK-POWER-UNLOCK "could not press Cancel after the unlock"
    cstate "$lockpow_overlay | not" "dialog gone" 5 || fail G-LOCK-POWER-UNLOCK "Cancel left the dialog up after the unlock"
    wait "$lockpow_reboot_pid" || true
    sleep 1
    [ "$(wc -l <"$POWER_LOG")" -eq "$lockpow_log_lines" ] ||
        fail G-LOCK-POWER-UNLOCK "a cancelled Restart reached logind: $(tail -n +$((lockpow_log_lines + 1)) "$POWER_LOG")"
    tuna_gsettings_reset org.gnome.desktop.screensaver restart-enabled
    pass G-LOCK-POWER-UNLOCK "an open Restart dialog stays off the lock screen without restart-enabled; with it the dialog moves there from its overlay when the session locks, and back when PAM unlocks it; Escape and Cancel end it without reaching logind"
    # The polkit agent follows the lock (#1637): only a parent's approval of
    # more screen time is asked for on the lock screen, and only once the time
    # is up; any other request waits, unanswered, for the unlock.
    polkit_ask() {
        gdbus call --system --timeout 300 --dest "$agent_name" --object-path "$agent_path" \
            --method org.freedesktop.PolicyKit1.AuthenticationAgent.BeginAuthentication \
            "$1" "Authentication is required while locked." "" "{}" "$2" \
            "[('unix-user', {'uid': <uint32 $(id -u)>})]" >"$ARTIFACTS/$2-reply" 2>&1 &
    }
    polkit_authenticate='any(.[]; .showing and .name == "Authenticate")'
    polkit_overlay='any((.layers // [])[]; .namespace == "tuna-polkit")'
    xdotool key super+l
    cstate '.locked' "locked for the polkit agent" 10 || fail G-POLKIT-LOCKED "Super+L did not lock"
    manual_fade_off || fail G-POLKIT-LOCKED "the lock's lightbox did not light off"
    polkit_locked_mark=$(($(wc -l <"$LOG") + 1))
    polkit_ask org.tuna.proof polkit-locked-other
    polkit_other_pid=$!
    wait_log "$polkit_locked_mark" '^tuna-shell-gtk: polkit request waits for the unlock$' 10 ||
        fail G-POLKIT-LOCKED "the agent did not put org.tuna.proof off until the unlock"
    sleep 1
    end_dump_until polkit-locked-waiting "$polkit_authenticate | not" 5 ||
        fail G-POLKIT-LOCKED "a request other than the extension showed a dialog on the lock screen"
    cstate ".locked and ($polkit_overlay | not)" "no polkit overlay behind the lock" 5 ||
        fail G-POLKIT-LOCKED "a request other than the extension opened its overlay behind the lock"
    if [ -s "$ARTIFACTS/polkit-locked-other-reply" ] || ! kill -0 "$polkit_other_pid" 2>/dev/null; then
        fail G-POLKIT-LOCKED "the waiting request was answered: $(cat "$ARTIFACTS/polkit-locked-other-reply")"
    fi
    polkit_ask org.freedesktop.Malcontent.SessionLimits.Extend polkit-locked-extend
    polkit_extend_pid=$!
    sleep 1
    # No time limit is reached, so the lock screen has a password entry,
    # whose keys nothing may take (LOCK-POLKIT has the other case).
    end_dump_until polkit-locked-extend "$polkit_authenticate | not" 5 ||
        fail G-POLKIT-LOCKED "the extension's request showed over the lock screen's password entry"
    if [ -s "$ARTIFACTS/polkit-locked-extend-reply" ] || ! kill -0 "$polkit_extend_pid" 2>/dev/null; then
        fail G-POLKIT-LOCKED "the waiting extension was answered: $(cat "$ARTIFACTS/polkit-locked-extend-reply")"
    fi
    scrot "$ARTIFACTS/24h-polkit-locked.png" >/dev/null
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1
    sleep 1
    xdotool type --delay 30 "$UNLOCK_PASSWORD"
    xdotool key Return
    cstate "(.locked | not) and ($polkit_overlay)" "unlocked with the waiting request's dialog" 15 ||
        fail G-POLKIT-LOCKED "the waiting request got no dialog after the unlock"
    end_dump_until polkit-unlocked "$polkit_authenticate" 10 ||
        fail G-POLKIT-LOCKED "the waiting request's dialog does not ask after the unlock"
    sleep 1
    xdotool key Escape
    polkit_end=$(($(date +%s) + 10))
    until [ -s "$ARTIFACTS/polkit-locked-other-reply" ] || [ "$(date +%s)" -gt "$polkit_end" ]; do sleep 0.3; done
    grep -q "PolicyKit1.Error.Cancelled" "$ARTIFACTS/polkit-locked-other-reply" ||
        fail G-POLKIT-LOCKED "cancelling did not answer the call: $(cat "$ARTIFACTS/polkit-locked-other-reply")"
    end_dump_until polkit-unlocked-extend "$polkit_authenticate" 10 ||
        fail G-POLKIT-LOCKED "the extension's request is not asked for in its turn"
    sleep 1
    xdotool type --delay 30 "not-it"
    xdotool key Return
    end_dump_until polkit-extend-failed 'any(.[]; .showing and (.name | test("Please try again")))' 10 ||
        fail G-POLKIT-LOCKED "a wrong password did not say so"
    kill -0 "$polkit_extend_pid" 2>/dev/null ||
        fail G-POLKIT-LOCKED "a wrong password answered the request: $(cat "$ARTIFACTS/polkit-locked-extend-reply")"
    xdotool type --delay 30 "tuna-proof"
    xdotool key Return
    polkit_end=$(($(date +%s) + 10))
    until [ -s "$ARTIFACTS/polkit-locked-extend-reply" ] || [ "$(date +%s)" -gt "$polkit_end" ]; do sleep 0.3; done
    grep -q "^()" "$ARTIFACTS/polkit-locked-extend-reply" ||
        fail G-POLKIT-LOCKED "the right password did not authorize: $(cat "$ARTIFACTS/polkit-locked-extend-reply")"
    cstate "$polkit_overlay | not" "polkit dialog gone" 5 ||
        fail G-POLKIT-LOCKED "the cancelled dialog stayed up"
    pass G-POLKIT-LOCKED "while locked with no time limit reached, no request shows a dialog, the screen-time extension's included; after the PAM unlock each is asked for in turn, where Escape cancels, a wrong password is refused and the right one authorizes"
    # Reduced Motion keeps GNOME's opacity change and drops the slide.
    tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
    cstate '.motion_policy == "fade-only"' "reduced curtain" ||
        fail G-LOCK-SLIDE "Reduced Motion did not reach the compositor"
    curtain_started=$(tval lock_curtain started)
    anim_clock 0
    cstate '.animation_clock_manual' "frozen reduced lock clock" ||
        fail G-LOCK-SLIDE "the clock file did not freeze animation time"
    xdotool key super+l
    cstate ".locked and .transitions.lock_curtain.started > $curtain_started" "reduced curtain lowering" 10 ||
        fail G-LOCK-SLIDE "the reduced-motion lock did not start its curtain"
    anim_clock 125
    tvalue lock_curtain 0 || fail G-LOCK-SLIDE "the curtain slid under Reduced Motion"
    tvalue lock_curtain 0.75 alpha || fail G-LOCK-SLIDE "the curtain did not fade in on ease-out-quad under Reduced Motion"
    anim_clock 250
    tvalue lock_curtain 1 alpha || fail G-LOCK-SLIDE "the reduced-motion curtain did not settle opaque"
    # Reduced Motion keeps the lightbox's fade (an opacity ease).
    cstate '.transitions.manual_fade.phase == "beat"' "reduced beat" 5 ||
        fail G-LOCK-MANUAL-FADE "the reduced-motion lock did not take its beat"
    anim_clock 700
    tvalue manual_fade "$("$PY" "$ROOT/scripts/lib/lock-fade-proof.py" alpha 450)" ||
        fail G-LOCK-MANUAL-FADE "under Reduced Motion the lightbox did not fade on ease-out quad"
    anim_clock 850
    cstate '.transitions.manual_fade.phase == "lit"' "reduced black" 5 ||
        fail G-LOCK-MANUAL-FADE "under Reduced Motion the lightbox did not reach black"
    real_clock || fail G-LOCK-SLIDE "removing the clock file did not resume real time"
    sleep 0.5
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1
    sleep 1
    xdotool type --delay 30 "$UNLOCK_PASSWORD"
    xdotool key Return
    cstate '(.locked | not)' "reduced-motion lock unlocked through PAM" 15 ||
        fail G-LOCK-SLIDE "the reduced-motion lock did not unlock"
    cstate '(.transitions.lock_curtain.active | not) and .transitions.lock_curtain.value == null' "reduced curtain gone" 5 ||
        fail G-LOCK-SLIDE "the reduced-motion curtain did not fade off"
    tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
    cstate '.motion_policy == "full"' "full motion after the curtain" ||
        fail G-LOCK-SLIDE "the full motion policy did not return"
    pass G-LOCK-SLIDE "the curtain lowers on lock and lifts only after PAM on GNOME's exact curves; fades only under Reduced Motion; instant with animations off"
    pass G-LOCK-MANUAL-FADE "a manual lock's landed curtain takes a 300 ms beat, then the lock screen eases to black over 300 ms ease-out quad (75% black at 150 ms, black at 300 ms, by pixel); the screen saver goes active only then; motion lights it off; the beat stays with animations off and the fade under Reduced Motion"

    pass G-DBUS-LOCK "org.gnome.Shell exposes the screen-saver object and Lock waits for confirmation"

    # GNOME's unlock dialog (unlockDialog.js and swipeTracker.js, 51.0).
    # A key lifts the clock curtain over CROSSFADE_TIME 300 ms ease-out
    # quad: the clock fades, rises 200 px and shrinks toward 30% while the
    # prompt fades in from 200 px below at 30%; Escape brings the clock
    # back the same way. The shell reads this proof's animation clock, so
    # its traced frames are sampled at exact delays and checked against
    # GNOME's formulas (scripts/lib/lock-curtain-proof.py).
    curtain_here() { curtain_from=$(($(wc -l < "$LOG") + 1)); }
    curtain() {
        curtain_command=$1
        shift
        "$PY" "$ROOT/scripts/lib/lock-curtain-proof.py" "$curtain_command" "$LOG" "$curtain_from" "$@"
    }
    curtain_clock=0
    # Move the frozen animation clock on by $1 ms.
    curtain_after() {
        curtain_clock=$((curtain_clock + $1))
        anim_clock "$curtain_clock"
    }
    curtain_x=$((WIDTH / 2))
    curtain_y=$((HEIGHT * 3 / 4))
    # Move the held pointer through steps $1..$2 of 10 px up from the
    # press, slowly.
    curtain_move() {
        for curtain_step in $(seq "$1" "$2"); do
            xdotool mousemove --window "$WID" "$curtain_x" $((curtain_y - curtain_step * 10))
            sleep 0.05
        done
    }
    xdotool key super+l
    cstate '.locked' "unlock dialog locked" 10 || fail G-LOCK-CURTAIN-CLOCK "Super+L did not lock"
    sleep 1
    # Freeze the clock only once the manual lock's lightbox is black, so
    # its beat or fade is not held under the curtain's frames.
    cstate '.transitions.manual_fade.phase | IN("landing", "beat", "fading") | not' "manual fade settled" 10 ||
        fail G-LOCK-CURTAIN-CLOCK "the manual lock's lightbox did not settle"
    anim_clock 0
    cstate '.animation_clock_manual' "frozen unlock dialog clock" ||
        fail G-LOCK-CURTAIN-CLOCK "the clock file did not freeze animation time"
    first_password_char=${UNLOCK_PASSWORD%"${UNLOCK_PASSWORD#?}"}
    curtain_here
    xdotool type --delay 30 "$first_password_char"
    curtain line "ease to=prompt from=0.0000 duration=300 nominal=300 mode=ease-out-quad motion=true clock=manual" ||
        fail G-LOCK-CURTAIN-CLOCK "a printable key did not start GNOME's 300 ms ease-out quad on the frozen clock"
    curtain_after 150
    curtain frame 0.75 true ||
        fail G-LOCK-CURTAIN-CLOCK "150 ms in, the curtain was not at ease-out quad 75% (clock 150 px up at 47.5%, prompt 50 px below at 82.5%)"
    scrot "$ARTIFACTS/29a-unlock-dialog-150ms.png" >/dev/null
    curtain_after 150
    curtain line "settled page=prompt progress=1.0000" ||
        fail G-LOCK-CURTAIN-CLOCK "the prompt did not settle 300 ms after the key"
    curtain_here
    xdotool key Escape
    curtain line "ease to=clock from=1.0000 duration=300 nominal=300 mode=ease-out-quad motion=true clock=manual" ||
        fail G-LOCK-CURTAIN-CLOCK "Escape did not ease the clock back over 300 ms"
    curtain_after 150
    curtain frame 0.25 true ||
        fail G-LOCK-CURTAIN-CLOCK "150 ms after Escape, the curtain was not at ease-out quad 25%"
    scrot "$ARTIFACTS/29b-unlock-dialog-escape-150ms.png" >/dev/null
    curtain_after 150
    curtain line "settled page=clock progress=0.0000" ||
        fail G-LOCK-CURTAIN-CLOCK "the clock did not settle 300 ms after Escape"
    cstate '.locked' "still locked after the unlock dialog" 2 ||
        fail G-LOCK-CURTAIN-CLOCK "the curtain unlocked the session"
    pass G-LOCK-CURTAIN-CLOCK "a key lifts the curtain and Escape lowers it over 300 ms ease-out quad; frames at 0, 150 and 300 ms on the frozen clock match unlockDialog.js 51"

    # Reduced Motion keeps the opacity change and drops the translation
    # and scale; with animations off the pages switch at once.
    tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
    cstate '.motion_policy == "fade-only"' "reduced unlock dialog" ||
        fail G-LOCK-CURTAIN-POLICY "Reduced Motion did not reach the session"
    curtain_here
    xdotool key Return
    curtain line "ease to=prompt from=0.0000 duration=300 nominal=300 mode=ease-out-quad motion=false clock=manual" ||
        fail G-LOCK-CURTAIN-POLICY "Reduced Motion did not keep the 300 ms fade"
    curtain_after 150
    curtain frame 0.75 false ||
        fail G-LOCK-CURTAIN-POLICY "under Reduced Motion the pages moved or scaled, or did not fade"
    curtain_after 150
    curtain line "settled page=prompt progress=1.0000" ||
        fail G-LOCK-CURTAIN-POLICY "the reduced-motion prompt did not settle"
    curtain_here
    xdotool key Escape
    curtain line "ease to=clock from=1.0000 duration=300 nominal=300 mode=ease-out-quad motion=false clock=manual" ||
        fail G-LOCK-CURTAIN-POLICY "under Reduced Motion Escape did not start the 300 ms fade back"
    curtain_after 150
    curtain frame 0.25 false ||
        fail G-LOCK-CURTAIN-POLICY "under Reduced Motion Escape did not fade the clock back in place"
    curtain_after 150
    curtain line "settled page=clock progress=0.0000" ||
        fail G-LOCK-CURTAIN-POLICY "the reduced-motion clock did not settle"
    tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
    cstate '.motion_policy == "full"' "full unlock dialog motion" ||
        fail G-LOCK-CURTAIN-POLICY "the full motion policy did not return"
    tuna_gsettings_set org.gnome.desktop.interface enable-animations false
    cstate '(.animations_enabled | not)' "unlock dialog without animations" ||
        fail G-LOCK-CURTAIN-POLICY "enable-animations false did not reach the session"
    curtain_here
    xdotool key Return
    curtain line "ease to=prompt from=0.0000 duration=0 nominal=300 mode=ease-out-quad motion=false clock=instant" ||
        fail G-LOCK-CURTAIN-POLICY "with animations off the prompt did not come at once"
    curtain line "settled page=prompt progress=1.0000" ||
        fail G-LOCK-CURTAIN-POLICY "with animations off the prompt did not settle at once"
    curtain_here
    xdotool key Escape
    curtain line "ease to=clock from=1.0000 duration=0 nominal=300 mode=ease-out-quad motion=false clock=instant" ||
        fail G-LOCK-CURTAIN-POLICY "with animations off the clock did not come back at once"
    curtain line "settled page=clock progress=0.0000" ||
        fail G-LOCK-CURTAIN-POLICY "with animations off the clock did not settle at once"
    tuna_gsettings_set org.gnome.desktop.interface enable-animations true
    cstate '.motion_policy == "full"' "unlock dialog motion restored" ||
        fail G-LOCK-CURTAIN-POLICY "enable-animations true did not reach the session"
    pass G-LOCK-CURTAIN-POLICY "Reduced Motion keeps the unlock dialog's 300 ms fade without motion; with animations off it switches at once"

    # A real pointer drag (xdotool through the nested compositor): once
    # past Clutter's 16 px the curtain follows the pointer over a page of
    # the stack's height; a slow release settles on the nearer page and a
    # flick reaches the prompt from a short drag, both on swipeTracker.js's
    # projection and ease-out cubic duration, sampled on the frozen clock.
    curtain_here
    xdotool mousemove --window "$WID" "$curtain_x" "$curtain_y" mousedown 1
    curtain_move 1 3
    curtain_distance=$(curtain distance) ||
        fail G-LOCK-CURTAIN-DRAG "a 30 px drag did not take the curtain"
    # 30% of the page, then held still so no velocity remains.
    curtain_steps=$((curtain_distance * 3 / 100))
    [ "$curtain_steps" -ge 3 ] || curtain_steps=3
    curtain_move 4 "$curtain_steps"
    sleep 0.4
    curtain follow $((curtain_steps * 10)) 10 >/dev/null ||
        fail G-LOCK-CURTAIN-DRAG "the curtain did not follow the held pointer"
    scrot "$ARTIFACTS/29c-unlock-dialog-drag-held.png" >/dev/null
    xdotool mouseup 1
    curtain_result=$(curtain release) ||
        fail G-LOCK-CURTAIN-DRAG "the slow release did not follow swipeTracker.js"
    # shellcheck disable=SC2086 # END DURATION PROGRESS VELOCITY
    set -- $curtain_result
    curtain_end=$1 curtain_ms=$2
    [ "$curtain_end" = 0 ] ||
        fail G-LOCK-CURTAIN-DRAG "a slow release short of half way did not fall back to the clock ($curtain_result)"
    curtain line "mode=ease-out-cubic motion=true clock=manual" ||
        fail G-LOCK-CURTAIN-DRAG "the release did not ease out cubic on the frozen clock"
    curtain_after 100
    curtain eased 100 true >/dev/null ||
        fail G-LOCK-CURTAIN-DRAG "100 ms into the release the curtain was off GNOME's ease-out cubic"
    curtain_after $((${curtain_ms%.*} + 1))
    curtain line "settled page=clock progress=0.0000" ||
        fail G-LOCK-CURTAIN-DRAG "the released curtain did not settle on the clock"
    # A flick: about a third of the page in 20 px steps 25 ms apart,
    # released at once. The release velocity comes from the compositor's
    # event times, so a loaded runner may merge events; every attempt must
    # still follow GNOME, and one must be fast enough to project.
    curtain_flick_steps=$((curtain_distance * 35 / 2000))
    [ "$curtain_flick_steps" -ge 2 ] || curtain_flick_steps=2
    curtain_flicked=
    for _ in 1 2 3; do
        curtain_here
        set -- mousemove --window "$WID" "$curtain_x" "$curtain_y" mousedown 1
        for curtain_step in $(seq 1 "$curtain_flick_steps"); do
            set -- "$@" sleep 0.025 mousemove --window "$WID" "$curtain_x" $((curtain_y - curtain_step * 20))
        done
        xdotool "$@" mouseup 1
        curtain_result=$(curtain release) ||
            fail G-LOCK-CURTAIN-DRAG "a flick's release did not follow swipeTracker.js"
        # shellcheck disable=SC2086 # END DURATION PROGRESS VELOCITY
        set -- $curtain_result
        curtain_end=$1 curtain_ms=$2 curtain_progress=$3 curtain_velocity=$4
        curtain line "mode=ease-out-cubic motion=true clock=manual" ||
            fail G-LOCK-CURTAIN-DRAG "a flick's release did not ease out cubic on the frozen clock"
        curtain_after $((${curtain_ms%.*} + 1))
        if [ "$curtain_end" = 1 ] &&
            "$PY" -c 'import sys; sys.exit(not (float(sys.argv[1]) >= 0.3 and float(sys.argv[2]) < 0.5))' \
                "$curtain_velocity" "$curtain_progress"; then
            curtain line "settled page=prompt progress=1.0000" ||
                fail G-LOCK-CURTAIN-DRAG "the flicked prompt did not settle"
            curtain_flicked=1
            break
        fi
        echo "tuna-gtk-shell-proof: G-LOCK-CURTAIN-DRAG flick too slow to project ($curtain_result), again"
        curtain line "settled page=" || fail G-LOCK-CURTAIN-DRAG "a flick did not settle"
        if [ "$curtain_end" = 1 ]; then
            curtain_here
            xdotool key Escape
            curtain line "ease to=clock from=1.0000 duration=300 nominal=300 mode=ease-out-quad motion=true clock=manual" ||
                fail G-LOCK-CURTAIN-DRAG "Escape did not start the clock back after a flick"
            curtain_after 300
            curtain line "settled page=clock progress=0.0000" ||
                fail G-LOCK-CURTAIN-DRAG "Escape did not bring the clock back after a flick"
        fi
    done
    [ -n "$curtain_flicked" ] ||
        fail G-LOCK-CURTAIN-DRAG "no flick from a third of the page reached the prompt on its velocity"
    scrot "$ARTIFACTS/29d-unlock-dialog-flicked.png" >/dev/null
    curtain_here
    xdotool key Escape
    curtain line "ease to=clock from=1.0000 duration=300 nominal=300 mode=ease-out-quad motion=true clock=manual" ||
        fail G-LOCK-CURTAIN-DRAG "Escape did not start the clock back after the flick"
    curtain_after 300
    curtain line "settled page=clock progress=0.0000" ||
        fail G-LOCK-CURTAIN-DRAG "Escape did not bring the clock back after the flick"
    # Past half way and held: released, the prompt comes up and takes the
    # password; PAM unlocks as ever.
    curtain_here
    xdotool mousemove --window "$WID" "$curtain_x" "$curtain_y" mousedown 1
    curtain_steps=$((curtain_distance * 7 / 100))
    curtain_move 1 "$curtain_steps"
    sleep 0.4
    curtain follow $((curtain_steps * 10)) 10 >/dev/null ||
        fail G-LOCK-CURTAIN-DRAG "the curtain did not follow the pointer past half way"
    xdotool mouseup 1
    curtain_result=$(curtain release) ||
        fail G-LOCK-CURTAIN-DRAG "the release past half way did not follow swipeTracker.js"
    # shellcheck disable=SC2086 # END DURATION PROGRESS VELOCITY
    set -- $curtain_result
    curtain_end=$1 curtain_ms=$2
    [ "$curtain_end" = 1 ] ||
        fail G-LOCK-CURTAIN-DRAG "a slow release past half way did not settle on the prompt ($curtain_result)"
    curtain line "mode=ease-out-cubic motion=true clock=manual" ||
        fail G-LOCK-CURTAIN-DRAG "the release past half way did not ease out cubic on the frozen clock"
    curtain_after 100
    curtain eased 100 true >/dev/null ||
        fail G-LOCK-CURTAIN-DRAG "100 ms into the release the prompt was off GNOME's ease-out cubic"
    curtain_after $((${curtain_ms%.*} + 1))
    curtain line "settled page=prompt progress=1.0000" ||
        fail G-LOCK-CURTAIN-DRAG "the dragged prompt did not settle"
    xdotool type --delay 30 "$UNLOCK_PASSWORD"
    xdotool key Return
    cstate '(.locked | not)' "unlock dialog drag unlocked through PAM" 15 ||
        fail G-LOCK-CURTAIN-DRAG "the prompt a drag lifted did not unlock through PAM"
    real_clock || fail G-LOCK-CURTAIN-DRAG "removing the clock file did not resume real time"
    pass G-LOCK-CURTAIN-DRAG "a real pointer drag moves the curtain with the pointer past 16 px; slow releases settle on the nearer page and a flick on its velocity, on swipeTracker.js's projection and ease-out cubic; the dragged prompt unlocks through PAM"

    # GNOME's global swipe trackers are not allowed on the lock screen:
    # a three-finger swipe under way when the lock engages ends cancelled
    # (the overview falls back closed), and its tail goes nowhere.
    cstate '(.locked | not) and .overview_open == false and .overview_progress == 0' "desktop before the locked swipe" 10 ||
        fail G-LOCK-SWIPE-SECURITY "the session was not back on the desktop"
    lock_ws=$(jq .active_workspace "$CSTATE")
    swipe_phase begin 0 0
    swipe_phase update 0 -60
    cstate '.overview_progress > 0' "overview following the swipe" 5 ||
        fail G-LOCK-SWIPE-SECURITY "a vertical three-finger swipe did not move the overview"
    xdotool key super+l
    cstate ".locked and .overview_open == false and .overview_progress == 0 and .active_workspace == $lock_ws" "lock cancelled the swipe" 10 ||
        fail G-LOCK-SWIPE-SECURITY "the swipe under way at lock did not end cancelled"
    swipe_phase update 0 -300
    swipe_phase end 0 0
    cstate ".locked and .overview_open == false and .overview_progress == 0 and .active_workspace == $lock_ws" "the swipe's tail went nowhere" 5 ||
        fail G-LOCK-SWIPE-SECURITY "the tail of a pre-lock swipe moved the session"

    # The clock's hint (unlockDialog.js 51 UnlockDialogClock): hidden
    # until the idle monitor's HINT_TIMEOUT (4 s) watch fires, then eased
    # in over CROSSFADE_TIME on Clutter's default ease-out cubic.
    curtain_here
    curtain_clock=0
    anim_clock 0
    cstate '.animation_clock_manual' "frozen hint clock" ||
        fail G-LOCK-CURTAIN-HINT "the clock file did not freeze animation time"
    curtain absent 2.5 "hint ease" ||
        fail G-LOCK-CURTAIN-HINT "the hint showed before 4 s of idle"
    curtain line "hint ease to=1 from=0.000 duration=300 nominal=300 mode=ease-out-cubic clock=manual" ||
        fail G-LOCK-CURTAIN-HINT "4 s of idle did not start the hint's 300 ms fade"
    curtain_after 150
    curtain line "hint frame opacity=0.875" ||
        fail G-LOCK-CURTAIN-HINT "150 ms in, the hint was not at ease-out cubic 87.5%"
    curtain_after 150
    curtain line "hint settled opacity=1.000" ||
        fail G-LOCK-CURTAIN-HINT "the hint did not settle 300 ms after the watch"
    # power-save-mode-changed hides it at once; it shows again only after
    # the next input and another 4 s.
    tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
    cstate '.motion_policy == "fade-only"' "reduced hint" ||
        fail G-LOCK-CURTAIN-HINT "Reduced Motion did not reach the session"
    curtain_here
    power_save_set 3
    power_save_set 0
    curtain line "hint hidden" ||
        fail G-LOCK-CURTAIN-HINT "a power-save change did not hide the hint"
    curtain_here
    xdotool key Shift_L
    curtain line "hint ease to=1 from=0.000 duration=300 nominal=300 mode=ease-out-cubic clock=manual" ||
        fail G-LOCK-CURTAIN-HINT "under Reduced Motion the hint did not keep its 300 ms fade"
    curtain_after 150
    curtain line "hint frame opacity=0.875" ||
        fail G-LOCK-CURTAIN-HINT "under Reduced Motion the hint was off ease-out cubic"
    curtain_after 150
    curtain line "hint settled opacity=1.000" ||
        fail G-LOCK-CURTAIN-HINT "under Reduced Motion the hint did not settle"
    tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
    tuna_gsettings_set org.gnome.desktop.interface enable-animations false
    cstate '(.animations_enabled | not)' "hint without animations" ||
        fail G-LOCK-CURTAIN-HINT "enable-animations false did not reach the session"
    curtain_here
    power_save_set 3
    power_save_set 0
    curtain line "hint hidden" ||
        fail G-LOCK-CURTAIN-HINT "a power-save change did not hide the hint"
    curtain_here
    xdotool key Shift_L
    curtain line "hint ease to=1 from=0.000 duration=0 nominal=300 mode=ease-out-cubic clock=instant" ||
        fail G-LOCK-CURTAIN-HINT "with animations off the hint did not show at once"
    curtain line "hint settled opacity=1.000" ||
        fail G-LOCK-CURTAIN-HINT "with animations off the hint did not settle at once"
    tuna_gsettings_set org.gnome.desktop.interface enable-animations true
    cstate '.motion_policy == "full"' "hint motion restored" ||
        fail G-LOCK-CURTAIN-HINT "the full motion policy did not return"
    pass G-LOCK-CURTAIN-HINT "the hint stays hidden until 4 s of idle, then fades in over 300 ms ease-out cubic on the frozen clock; a power-save change hides it at once; Reduced Motion keeps the fade and animations off show it at once"

    # swipeTracker.js's touchpad gestures on the unlock dialog: a
    # three-finger swipe (natural scrolling: fingers up lift the curtain)
    # and a two-finger scroll ended by the axis stop, over
    # TOUCHPAD_BASE_HEIGHT, released on the touchpad thresholds.
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad natural-scroll true
    scroll_phase() {
        swipe_sequence=$((swipe_sequence + 1))
        printf '{"phase":"scroll","dx":0,"dy":%s,"stop":%s,"sequence":%s}\n' \
            "$1" "$2" "$swipe_sequence" >"$TUNA_PROOF_SWIPE_INPUT.tmp"
        mv "$TUNA_PROOF_SWIPE_INPUT.tmp" "$TUNA_PROOF_SWIPE_INPUT"
        swipe_consumed "$swipe_sequence"
        sleep 0.2
    }
    curtain_here
    swipe_phase begin 0 0
    swipe_phase update 0 -20
    swipe_phase update 0 -100
    swipe_phase update 0 -100
    curtain line "swipe begin source=swipe progress=0.0000 distance=300" ||
        fail G-LOCK-CURTAIN-TOUCHPAD "a three-finger swipe did not take the curtain"
    curtain frame 0.7333 true ||
        fail G-LOCK-CURTAIN-TOUCHPAD "the curtain did not follow the swipe over 300 px"
    swipe_phase end 0 0
    curtain_result=$(curtain release) ||
        fail G-LOCK-CURTAIN-TOUCHPAD "the swipe's release did not follow swipeTracker.js"
    # shellcheck disable=SC2086 # END DURATION PROGRESS VELOCITY
    set -- $curtain_result
    [ "$1" = 1 ] || fail G-LOCK-CURTAIN-TOUCHPAD "a swipe two thirds up did not reach the prompt ($curtain_result)"
    curtain_after $((${2%.*} + 1))
    curtain line "settled page=prompt progress=1.0000" ||
        fail G-LOCK-CURTAIN-TOUCHPAD "the swiped prompt did not settle"
    cstate ".locked and .overview_open == false and .overview_progress == 0 and .active_workspace == $lock_ws" "locked swipe left the session alone" 5 ||
        fail G-LOCK-SWIPE-SECURITY "a swipe while locked moved the overview or the workspace"
    pass G-LOCK-SWIPE-SECURITY "a swipe under way at lock ends cancelled; swipes while locked reach only the lock screen, the overview stays closed and the workspace unchanged"
    curtain_here
    xdotool key Escape
    curtain line "ease to=clock from=1.0000 duration=300 nominal=300 mode=ease-out-quad motion=true clock=manual" ||
        fail G-LOCK-CURTAIN-TOUCHPAD "Escape did not start the clock back after the swipe"
    curtain_after 300
    curtain line "settled page=clock progress=0.0000" ||
        fail G-LOCK-CURTAIN-TOUCHPAD "the clock did not come back after the swipe"
    curtain_here
    for _ in 1 2 3 4; do
        scroll_phase 40 false
    done
    curtain line "swipe begin source=scroll progress=0.0000 distance=300" ||
        fail G-LOCK-CURTAIN-TOUCHPAD "a two-finger scroll did not take the curtain"
    curtain frame 0.5333 true ||
        fail G-LOCK-CURTAIN-TOUCHPAD "the curtain did not follow the scroll"
    curtain absent 0.5 "swipe end " ||
        fail G-LOCK-CURTAIN-TOUCHPAD "the scroll ended before the axis stop"
    scroll_phase 0 true
    curtain_result=$(curtain release) ||
        fail G-LOCK-CURTAIN-TOUCHPAD "the axis stop did not end the scroll on swipeTracker.js's release"
    # shellcheck disable=SC2086 # END DURATION PROGRESS VELOCITY
    set -- $curtain_result
    [ "$1" = 1 ] || fail G-LOCK-CURTAIN-TOUCHPAD "a scroll past half way did not reach the prompt ($curtain_result)"
    curtain_after $((${2%.*} + 1))
    curtain line "settled page=prompt progress=1.0000" ||
        fail G-LOCK-CURTAIN-TOUCHPAD "the scrolled prompt did not settle"
    xdotool type --delay 30 "$UNLOCK_PASSWORD"
    xdotool key Return
    cstate '(.locked | not)' "touchpad-lifted prompt unlocked through PAM" 15 ||
        fail G-LOCK-CURTAIN-TOUCHPAD "the prompt a touchpad scroll lifted did not unlock through PAM"
    real_clock || fail G-LOCK-CURTAIN-TOUCHPAD "removing the clock file did not resume real time"
    tuna_gsettings_reset org.gnome.desktop.peripherals.touchpad natural-scroll
    pass G-LOCK-CURTAIN-TOUCHPAD "an injected three-finger swipe and a two-finger scroll ended by the axis stop lift the curtain and settle on swipeTracker.js's touchpad projection; the lifted prompt unlocks through PAM"

    # A short idle policy must fade, cancel on activity, then latch only
    # after the configured lock delay. Waking the blank stage cannot unlock.
    tuna_gsettings_set org.gnome.desktop.interface enable-animations true
    tuna_gsettings_set org.gnome.desktop.screensaver lock-delay 15
    tuna_gsettings_set org.gnome.desktop.session idle-delay 2
    cstate '.idle_timeout_ms == 17000' "short idle policy" 5 || fail G-IDLE-FADE "idle policy not applied"
    xdotool mousemove --window "$WID" 20 $((HEIGHT - 20))
    cstate '(.locked | not) and .idle_blank_alpha > 0.25 and .idle_blank_alpha < 0.95' "idle fade" 10 ||
        fail G-IDLE-FADE "no cancellable fade before lock"
    scrot "$ARTIFACTS/27-idle-fade.png" >/dev/null
    xdotool mousemove --window "$WID" 30 $((HEIGHT - 30))
    cstate '(.locked | not) and .idle_blank_alpha == 0' "fade cancelled" 5 ||
        fail G-IDLE-FADE "activity did not cancel fade"
    cstate '(.locked | not) and .idle_blank_alpha == 1' "blank before lock delay" 15 ||
        fail G-IDLE-FADE "blank stage did not precede delayed lock"
    cstate '.locked and .idle_blank_alpha == 1' "idle locked" 10 ||
        fail G-IDLE-FADE "lock-delay did not latch"
    scrot "$ARTIFACTS/28-idle-blank-locked.png" >/dev/null
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1
    cstate '.locked and .idle_blank_alpha == 0' "woke while still locked" 5 ||
        fail G-IDLE-FADE "waking the blank stage bypassed the lock"
    sleep 1
    xdotool type --delay 30 "$UNLOCK_PASSWORD"
    xdotool key Return
    cstate '(.locked | not)' "idle lock authenticated" 15 || fail G-IDLE-FADE "idle lock failed to unlock through PAM"
    tuna_gsettings_set org.gnome.desktop.session idle-delay 300
    tuna_gsettings_set org.gnome.desktop.screensaver lock-delay 0
    tuna_gsettings_reset org.gnome.desktop.screensaver picture-uri
    pass G-IDLE-FADE "idle fade cancels on activity, blanks before lock-delay, and wake keeps PAM mandatory"
    # Include every lock wake, rejection and accepted unlock above, while
    # keeping the evidence separate from unrelated authentication dialogs.
    sed -n "${lock_focus_log_start},\$p" "$LOG" > "$ARTIFACTS/lock-focus.log"
    if grep -q 'GtkText - did not receive a focus-out event' "$ARTIFACTS/lock-focus.log"; then
        fail G-LOCK-FOCUS "password entry lost focus without clearing its cursor blink callback"
    fi
    pass G-LOCK-FOCUS "password rejection and acceptance leave no GtkText focus-out warning"

    # GNOME's lock-screen notifications and notification sounds (#348).
    notify_lock_proof

else
    echo "tuna-gtk-shell-proof: G-UNLOCK skipped (no pam_wrapper)"
fi

# Insert a workspace from a thumbnail gap. Keep a window in the old
# home and one to its right, so the dynamic count must grow by one.
window_menu
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-insert-right.json" 20 \
    --press "Move to Workspace Right" || fail G-WS-INSERT "could not seed a second workspace"
xdotool key Super_L
cstate '.overview_open and (.thumbnails | length) >= 3' "insertion overview" ||
    fail G-WS-INSERT "no workspace thumbnails"
sleep 1
insert_count="$(jq '.thumbnails | length' "$CSTATE")"
insert_window="$(jq -r '.previews[0].id' "$CSTATE")"
insert_at="$(jq -r '.thumbnails[1].workspace' "$CSTATE")"
read -r sx sy tx ty <<EOF2
$(jq -r '[.previews[0].rect, .thumbnails[0].rect] | "\(.[0][0] + .[0][2] / 2 | floor) \(.[0][1] + .[0][3] / 2 | floor) \(.[1][0] + .[1][2] + 3) \(.[1][1] + .[1][3] / 2 | floor)"' "$CSTATE")
EOF2
xdotool mousemove --window "$WID" "$sx" "$sy" mousedown 1
for step in $(seq 1 12); do
    xdotool mousemove --window "$WID" $((sx + (tx - sx) * step / 12)) $((sy + (ty - sy) * step / 12))
    sleep 0.05
done
cstate ".workspace_placeholder.workspace == $insert_at" "placeholder" ||
    fail G-WS-INSERT "thumbnail gap did not show an insertion placeholder"
scrot "$ARTIFACTS/27-workspace-insertion-placeholder.png" >/dev/null
xdotool mouseup 1
cstate "(.thumbnails | length) == $insert_count + 1 and any(.windows[]; .id == $insert_window and .workspace == $insert_at)" "workspace inserted" ||
    fail G-WS-INSERT "placeholder drop did not insert and move the window"
pass G-WS-INSERT "thumbnail gap shows a placeholder and inserts a dynamic workspace on drop"
xdotool key Escape

# A real Wayland requester drives the GTK consent UI and PermissionStore,
# rather than injecting an answer into the compositor's test state.
for app in allow deny; do
    cat >"$XDG_DATA_HOME/applications/tuna-consent-$app.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Consent $app
Exec=true
NoDisplay=true
DESKTOP
done
for scenario in allow remembered-allow deny remembered-deny unknown; do
    case "$scenario" in
        *allow) consent_app=tuna-consent-allow ;;
        *deny) consent_app=tuna-consent-deny ;;
        unknown) consent_app=tuna-consent-unknown ;;
    esac
    trigger="$ARTIFACTS/consent-$scenario.request"
    consent_log="$ARTIFACTS/consent-$scenario.log"
    rm -f "$trigger"
    WAYLAND_DISPLAY="$SOCKET_NAME" "$COMPANIONS/shortcut-inhibit-client" "$consent_app" "$trigger" >"$consent_log" 2>&1 &
    INHIBITOR_PID=$!
    cstate ".focused_app_id == \"$consent_app\"" "consent client focused" || fail G-SHORTCUT-CONSENT "requester did not focus"
    touch "$trigger"
    end=$(($(date +%s) + 10))
    until grep -q INACTIVE "$consent_log" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
    grep -q INACTIVE "$consent_log" || fail G-SHORTCUT-CONSENT "request did not start inactive"
    sleep 0.7
    case "$scenario" in
        remembered-allow)
            end=$(($(date +%s) + 10))
            until grep -q '^ACTIVE' "$consent_log" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
            grep -q '^ACTIVE' "$consent_log" || fail G-SHORTCUT-CONSENT "remembered grant did not activate"
            ;;
        remembered-deny) ;;
        *)
            "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-consent-$scenario.json" 20 || fail G-SHORTCUT-CONSENT "dialog dump failed"
            case "$scenario" in
                allow) expected_title="Allow Consent allow to inhibit shortcuts?" ;;
                deny) expected_title="Allow Consent deny to inhibit shortcuts?" ;;
                unknown) expected_title="Allow this app to inhibit shortcuts?" ;;
            esac
            showing "$ARTIFACTS/a11y-consent-$scenario.json" "$expected_title" || fail G-SHORTCUT-CONSENT "application display name missing from consent"
            showing "$ARTIFACTS/a11y-consent-$scenario.json" Allow || fail G-SHORTCUT-CONSENT "Allow missing"
            showing "$ARTIFACTS/a11y-consent-$scenario.json" Deny || fail G-SHORTCUT-CONSENT "Deny missing"
            showing "$ARTIFACTS/a11y-consent-$scenario.json" "You can restore shortcuts by pressing Super+Escape" || fail G-SHORTCUT-CONSENT "escape hint missing"
            grep -q '^ACTIVE' "$consent_log" && fail G-SHORTCUT-CONSENT "request auto-granted before the user answered"
            answer=Deny
            [ "$scenario" = allow ] && answer=Allow
            "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-consent-answer-$scenario.json" 20 --press "$answer" || fail G-SHORTCUT-CONSENT "could not answer"
            sleep 0.7
            ;;
    esac
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-consent-after-$scenario.json" 20 || fail G-SHORTCUT-CONSENT "post-answer dump failed"
    showing "$ARTIFACTS/a11y-consent-after-$scenario.json" "Allow inhibiting shortcuts" && fail G-SHORTCUT-CONSENT "dialog remained visible or remembered decision prompted"
    case "$scenario" in
        *allow)
            grep -q '^ACTIVE' "$consent_log" || fail G-SHORTCUT-CONSENT "Allow did not activate"
            xdotool key super+Escape
            end=$(($(date +%s) + 5))
            until [ "$(grep -c '^INACTIVE' "$consent_log" || true)" -ge 2 ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
            [ "$(grep -c '^INACTIVE' "$consent_log" || true)" -ge 2 ] || fail G-SHORTCUT-CONSENT "emergency escape did not restore shortcuts"
            ;;
        *) if grep -q '^ACTIVE' "$consent_log"; then fail G-SHORTCUT-CONSENT "Deny granted inhibition"; fi ;;
    esac
    kill "$INHIBITOR_PID" 2>/dev/null || true
    wait "$INHIBITOR_PID" 2>/dev/null || true
    INHIBITOR_PID=""
    sleep 0.3
done
jq -e '."tuna-consent-allow.desktop" == ["GRANTED"] and ."tuna-consent-deny.desktop" == ["DENIED"] and (has("tuna-consent-unknown.desktop") | not)' "$ARTIFACTS/shortcut-permissions.json" >/dev/null || fail G-SHORTCUT-CONSENT "PermissionStore did not remember exactly the known apps"
pass G-SHORTCUT-CONSENT "live requests require Allow, Deny stays inactive, known app decisions persist without prompting, unknown apps are not remembered, Super+Escape restores input"

# Bells, input-feedback-sounds and the slider's feedback (#353).
sound_alerts_proof

# Every transient animation (#501) that ran with animations on played
# for its full GNOME duration and settled: the OSD and its level, the
# banners, the panel menus, the quick-settings submenus, the popup
# submenus, the modals, the message list items/groups and the window
# menu (BoxPointer fade in, full close; windowMenu.js:239).
for spec in osd:100 osd-level:100 banner:200 menu:150 submenu:400 popup-submenu:250 modal:100 window-menu:150 message:100 message-group:200 card-expand:200; do
    name="${spec%%:*}"
    grep -q "tuna-shell-gtk: transient $name settled after [0-9]* ms of ${spec#*:} ms" "$LOG" ||
        fail G-TRANSIENT-SETTLE "no $name animation settled over ${spec#*:} ms"
done
# Panel menus open as BoxPointer does: rising 6px and growing from 96%.
grep -q "tuna-shell-gtk: transient menu open motion=true rise=6 scale=0.96" "$LOG" ||
    fail G-TRANSIENT-SETTLE "no panel menu opened with BoxPointer's 6px rise and 96% growth"
pass G-TRANSIENT-SETTLE "OSD, banners, panel menus (fade, rise and growth), quick-settings submenus, popup submenus, modals, message list items/groups, expanding cards and the window menu animate over GNOME's durations and settle"

# Part 1 wrote the dumps A11Y-GOLDEN checks: run alone, it checks them.
[ -n "$PROOF_SHARD" ] || a11y_golden_gate

# P-A11Y-05 (#351) runs last: its restart is the one G-SHELL-STABLE
# admits. The installed run keeps its original shell for
# G-INSTALLED-STABLE, so it proves only the focus indication.
a11y_focus_ring_proof
if [ "$INSTALLED_PACKAGE" = 0 ]; then a11y_transient_stable_proof; fi
if [ "$INSTALLED_PACKAGE" = 0 ]; then a11y_high_contrast_proof; fi
if [ "$INSTALLED_PACKAGE" = 0 ]; then a11y_text_size_proof; fi
if [ "$INSTALLED_PACKAGE" = 0 ]; then a11y_menu_restart_proof; fi

grep -q panicked "$LOG" && fail G-NOPANIC "panic in nested log"
shell_stable_gate
session_log_gates




# A hard shell crash must not leave a persistent monitor behind. Do this
# after the normal journey's stability assertion, then require supervision
# to start a new shell with its own monitor.
monitor_count=$(wc -l <"$ARTIFACTS/audio-monitor-pids")
read -r monitor_pid audio_shell_pid <<EOF
$(tail -n 1 "$ARTIFACTS/audio-monitor-pids")
EOF
if [ "$INSTALLED_PACKAGE" = 1 ]; then
    python3 "$ROOT/scripts/lib/installed-deb-proof.py" stable "$COMPOSITOR_PID" "tuna-gtk-proof-$$" "$ARTIFACTS/installed-package.json" "$ARTIFACTS/installed-start.json" "$ARTIFACTS/installed-stable.json"
    [ "$audio_shell_pid" = "$(jq -r '.shell.pid' "$ARTIFACTS/installed-stable.json")" ] || fail G-INSTALLED-STABLE "crash target is not the authenticated original GTK child"
    pass G-INSTALLED-STABLE "original installed compositor and GTK shell survived every original control assertion"
fi
kill -KILL "$audio_shell_pid"
end=$(($(date +%s) + 15))
while [ "$(date +%s)" -lt "$end" ]; do
    monitor_state="$(ps -o stat= -p "$monitor_pid" 2>/dev/null || true)"
    if { [ -z "$monitor_state" ] || echo "$monitor_state" | grep -q '^Z'; } &&
        [ "$(wc -l <"$ARTIFACTS/audio-monitor-pids")" -gt "$monitor_count" ]; then break; fi
    sleep 0.1
done
monitor_state="$(ps -o stat= -p "$monitor_pid" 2>/dev/null || true)"
{ [ -z "$monitor_state" ] || echo "$monitor_state" | grep -q '^Z'; } ||
    fail G-AUDIO-HELPER-EXIT "audio monitor survived its shell's hard crash"
[ "$(wc -l <"$ARTIFACTS/audio-monitor-pids")" -gt "$monitor_count" ] ||
    fail G-AUDIO-HELPER-EXIT "the supervised replacement shell did not start an audio monitor"
pass G-AUDIO-HELPER-EXIT "a hard shell crash terminates its monitor; the replacement starts a fresh one"
if [ "$INSTALLED_PACKAGE" = 1 ]; then
    python3 "$ROOT/scripts/lib/installed-deb-proof.py" replacement "$COMPOSITOR_PID" "tuna-gtk-proof-$$" "$ARTIFACTS/installed-package.json" "$ARTIFACTS/installed-stable.json" "$ARTIFACTS/installed-replacement.json"
    pass G-INSTALLED-RECOVERY "original installed compositor recovers with a new package-owned GTK shell"
fi

# G-END-SESSION-LOGOUT, last: confirming Log Out… has the session manager
# end the compositor, the session leader, through its orderly shutdown,
# as gnome-session's exit ends a GNOME session (#589).
end_monitor logout-confirm
end_bus_mark=1
END_SHELL=$(bus_owner org.gnome.Shell)
logout_mark=$(log_mark)
open_power_menu end-logout-final || fail G-END-SESSION-LOGOUT "could not open the power menu to log out"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-logout-final.json" 20 \
    --press "Log Out…" || fail G-END-SESSION-LOGOUT "could not press Log Out…"
end_dump_until end-logout-final-open 'any(.[]; .showing and (.name | test("logged out automatically in 60 seconds")))' 10 ||
    fail G-END-SESSION-LOGOUT "Log Out… showed no 60 s countdown"
end_bus open Logout 0 none || fail G-END-SESSION-LOGOUT "Log Out… did not reach Logout(0) and Open(0, 0, 60, [])"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-end-logout-confirm.json" 20 \
    --press "Log Out" >/dev/null 2>&1 || true
end=$(($(date +%s) + 20))
while kill -0 "$COMPOSITOR_PID" 2>/dev/null && [ "$(date +%s)" -le "$end" ]; do sleep 0.3; done
kill -0 "$COMPOSITOR_PID" 2>/dev/null && fail G-END-SESSION-LOGOUT "confirming Log Out did not end the session"
wait "$COMPOSITOR_PID" || fail G-END-SESSION-LOGOUT "the compositor did not exit gracefully on Log Out"
COMPOSITOR_PID=""
kill "$END_MONITOR_PID" 2>/dev/null || true
end_bus signal ConfirmedLogout || fail G-END-SESSION-LOGOUT "Log Out emitted no ConfirmedLogout"
log_wait "$logout_mark" "session manager: Logout confirmed" 1 ||
    fail G-END-SESSION-LOGOUT "the session manager never took the confirmation"
log_wait "$logout_mark" "session manager: ending the session" 1 ||
    fail G-END-SESSION-LOGOUT "the session manager did not end the session"
pass G-END-SESSION-LOGOUT "Log Out… asks org.gnome.SessionManager.Logout(0), answered once its dialog opens (listing the inhibiting app, counting down from 60); Cancel leaves the session; Log Out has the manager end the compositor gracefully"

if [ -n "${x11_display:-}" ]; then
    # Log Out above ended the compositor through its orderly shutdown.
    display_number="${x11_display#:}"
    if [ -e "/tmp/.X11-unix/X$display_number" ] || [ -e "/tmp/.X$display_number-lock" ]; then
        fail G-X11-CLEANUP "owned socket or display lock survived shutdown"
    fi
    pass G-X11-CLEANUP "graceful shutdown removes owned listening sockets and display lock"
fi

# A shard seals no media: scripts/lib/tuna-proof-shards.py merges the
# four parts' frames and seals them once.
if [ "$MEDIA_SOURCE" = 1 ] && [ -z "$PROOF_SHARD" ]; then
    "$PY" "$ROOT/scripts/lib/gtk_media_source.py" finish "$ROOT" "$ARTIFACTS"
fi

echo "tuna-gtk-shell-proof: OK, artifacts in $ARTIFACTS"
