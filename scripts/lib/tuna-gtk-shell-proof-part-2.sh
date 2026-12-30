# Sourced by tuna-gtk-shell-proof, in place, as part 2 of 4 of the
# full proof: the idle, wellbeing and later settings gates.
# Not a standalone script: it runs in the parent script's shell, with
# its variables, functions and traps. `--shard N` sources part N alone
# (after shard_enter_N); the full run sources all four in order.
# GNOME settings (#63): the idle lock follows idle-delay and
# lock-enabled as they change.
tuna_gsettings_set org.gnome.desktop.session idle-delay 600
cstate '.idle_timeout_ms == 610000' "idle 600" ||
    fail G-SETTINGS-IDLE "idle-delay 600 did not reach the compositor"
tuna_gsettings_set org.gnome.desktop.screensaver lock-enabled false
cstate '.idle_timeout_ms > 1e18' "lock off" ||
    fail G-SETTINGS-IDLE "lock-enabled false did not turn the idle lock off"
tuna_gsettings_set org.gnome.desktop.screensaver lock-enabled true
tuna_gsettings_set org.gnome.desktop.session idle-delay 300
cstate '.idle_timeout_ms == 310000' "idle 300" ||
    fail G-SETTINGS-IDLE "the idle lock did not follow back to 300 s"
pass G-SETTINGS-IDLE "GNOME's idle-delay and lock-enabled set the idle lock live"

# Wellbeing (#354): the live shell records session-active history where
# GNOME Settings 51 reads it, with GNOME's field names and a startup edge
# from this journey (not fabricated usage).
HISTORY_FILE="$XDG_DATA_HOME/gnome-shell/session-active-history.json"
[ -s "$HISTORY_FILE" ] || fail G-WELLBEING-HISTORY "no history file at $HISTORY_FILE"
"$PY" - "$HISTORY_FILE" <<'PYHIST' || fail G-WELLBEING-HISTORY "history file failed validation"
import json, sys, time
transitions = json.load(open(sys.argv[1]))
assert transitions, "history is empty"
for t in transitions:
    assert set(t) == {"oldState", "newState", "wallTimeSecs"}, t
    assert t["oldState"] != t["newState"], t
    assert t["wallTimeSecs"] <= time.time() + 60, t
recent = [t for t in transitions if abs(t["wallTimeSecs"] - time.time()) < 7200]
assert recent, "no startup edge from this journey"
PYHIST
cp "$HISTORY_FILE" "$ARTIFACTS/wellbeing-history.json"
# Negative control: disabling recording deletes the file live through the
# settings watch (not the 30 s tick); re-enabling records again.
tuna_gsettings_set org.gnome.desktop.screen-time-limits history-enabled false
end=$(($(date +%s) + 15))
while [ -f "$HISTORY_FILE" ] && [ "$(date +%s)" -le "$end" ]; do sleep 1; done
[ ! -f "$HISTORY_FILE" ] || fail G-WELLBEING-HISTORY "history file survived history-enabled=false"
tuna_gsettings_reset org.gnome.desktop.screen-time-limits history-enabled
end=$(($(date +%s) + 15))
while [ ! -s "$HISTORY_FILE" ] && [ "$(date +%s)" -le "$end" ]; do sleep 1; done
[ -s "$HISTORY_FILE" ] || fail G-WELLBEING-HISTORY "history did not resume after re-enabling"
pass G-WELLBEING-HISTORY "the shell records GNOME-compatible session-active history, deleted while disabled"

# History was just deleted and restarted. A real 10 s daily limit must
# reach its deadline within this 20 s gate, post the limit notice and request
# grayscale without waiting for the 30 s background sample. Banners need DND
# off; the journey's DND state is restored after the break gate.
DND_BEFORE="$(gsettings get org.gnome.desktop.notifications show-banners)"
tuna_gsettings_set org.gnome.desktop.notifications show-banners true
sleep 2
limit_post_mark="$(wc -c <"$LOG")"
tuna_gsettings_set org.gnome.desktop.screen-time-limits daily-limit-seconds 10
tuna_gsettings_set org.gnome.desktop.screen-time-limits daily-limit-enabled true
LIMIT_BANNER=""
end=$(($(date +%s) + 20))
while [ "$(date +%s)" -le "$end" ]; do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-limit.json" 20 >/dev/null 2>&1 || continue
    if showing "$ARTIFACTS/a11y-wellbeing-limit.json" "Screen Time Limit Reached"; then LIMIT_BANNER=1; break; fi
    sleep 2
done
[ -n "$LIMIT_BANNER" ] || fail G-WELLBEING-LIMIT "no Screen Time Limit Reached banner"
scrot "$ARTIFACTS/25-wellbeing-limit.png" >/dev/null
grep -q "wellbeing: effect grayscale=true" "$LOG" || fail G-WELLBEING-LIMIT "no grayscale request in the shell log"
# GNOME parity: a 10 s limit is never exactly 600 s away, so it gets no
# "10 Minutes" warning; "Reached" is posted at Urgency.HIGH.
LIMIT_LOG="$(tail -c +"$((limit_post_mark + 1))" "$LOG")"
if printf '%s\n' "$LIMIT_LOG" | grep -q "Screen Time Limit in"; then
    fail G-WELLBEING-LIMIT "a 10 s limit posted the 10 minute warning (GNOME posts it only at exactly 600 s left)"
fi
LIMIT_ID="$(printf '%s\n' "$LIMIT_LOG" | sed -n 's/.*wellbeing: limit notice \([0-9]*\) posted urgency=high: Screen Time Limit Reached$/\1/p' | head -n1)"
[ -n "$LIMIT_ID" ] || fail G-WELLBEING-LIMIT "the limit notice was not posted at high urgency"
# Negative controls: grayscale off clears the request; the limit off
# returns the tracker to Active without a second notice.
tuna_gsettings_set org.gnome.desktop.screen-time-limits grayscale false
end=$(($(date +%s) + 15))
until grep -q "wellbeing: effect grayscale=false" "$LOG" || [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
grep -q "wellbeing: effect grayscale=false" "$LOG" || fail G-WELLBEING-LIMIT "grayscale=false did not clear the request"
limit_mark="$(wc -c <"$LOG")"
tuna_gsettings_reset org.gnome.desktop.screen-time-limits daily-limit-enabled
tuna_gsettings_reset org.gnome.desktop.screen-time-limits daily-limit-seconds
tuna_gsettings_reset org.gnome.desktop.screen-time-limits grayscale
end=$(($(date +%s) + 15))
until tail -c +"$((limit_mark + 1))" "$LOG" | grep -q "wellbeing: screen-time state Active" || [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
tail -c +"$((limit_mark + 1))" "$LOG" | grep -q "wellbeing: screen-time state Active" || fail G-WELLBEING-LIMIT "the tracker did not return to Active"
# GNOME destroys the notification once the limit is off: gone from the
# message list too, not just the banner.
tail -c +"$((limit_mark + 1))" "$LOG" | grep -q "wellbeing: limit notice $LIMIT_ID removed" ||
    fail G-WELLBEING-LIMIT "turning the limit off did not remove the limit notice"
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-limit-off.json" 20 ||
    fail G-WELLBEING-LIMIT "message list dump failed"
xdotool key Escape
if jq -e 'any(.[]; .name == "Screen Time Limit Reached")' "$ARTIFACTS/a11y-wellbeing-limit-off.json" >/dev/null; then
    fail G-WELLBEING-LIMIT "the limit notice outlived the limit in the message list"
fi
pass G-WELLBEING-LIMIT "the spent daily limit posts its high-urgency notice without a 10 minute warning, requests grayscale live, and is removed when the limit is off"

# Wellbeing bedtime limits (#1640, gnome-shell !4140): a controlled wall clock
# covers entering, 10 min warning, reaching (Time for bed + grayscale) and
# leaving bedtime at 03:00, combined with a daily limit (earliest wins).
bed_times="$("$PY" - <<'PYBEDTIME'
from datetime import datetime, timedelta
local_tz = datetime.now().astimezone().tzinfo
base = datetime.now(local_tz).replace(hour=0, minute=0, second=0, microsecond=0) + timedelta(days=1)
def ts(days, h, m):
    return int((base + timedelta(days=days)).replace(hour=h, minute=m, second=0).timestamp())
print(ts(0, 20, 0), ts(0, 21, 50), ts(0, 22, 0), ts(1, 3, 0), ts(1, 3, 10), ts(1, 3, 20))
PYBEDTIME
)" || fail G-WELLBEING-BEDTIME "could not compute controlled bedtime timestamps"
read -r BED_ENTER BED_WARN BED_REACH BED_LEAVE BED_DL_WARN BED_DL_REACH <<EOF
$bed_times
EOF

tuna_gsettings_set org.gnome.desktop.screen-time-limits history-enabled false ||
    fail G-WELLBEING-BEDTIME "could not pause history before controlled clock"
end=$(($(date +%s) + 15))
while [ -f "$HISTORY_FILE" ] && [ "$(date +%s)" -le "$end" ]; do sleep 0.5; done
[ ! -f "$HISTORY_FILE" ] || fail G-WELLBEING-BEDTIME "history file stayed before bedtime gate"
wellbeing_clock "$BED_ENTER"
tuna_gsettings_reset org.gnome.desktop.screen-time-limits history-enabled ||
    fail G-WELLBEING-BEDTIME "could not resume history on controlled clock"
end=$(($(date +%s) + 15))
while [ ! -s "$HISTORY_FILE" ] && [ "$(date +%s)" -le "$end" ]; do sleep 0.5; done
[ -s "$HISTORY_FILE" ] || fail G-WELLBEING-BEDTIME "history did not start on controlled clock"
xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2)) ||
    fail G-WELLBEING-BEDTIME "keep-alive failed"

# 1) Entering bedtime with a later 3 h daily limit (23:00 vs 22:00 bedtime):
#    tracker stays Active with neutral effects and no notice.
bed_enter_mark="$(log_mark)"
tuna_gsettings_set org.gnome.desktop.screen-time-limits daily-limit-seconds 10800 ||
    fail G-WELLBEING-BEDTIME "could not set daily-limit-seconds"
tuna_gsettings_set org.gnome.desktop.screen-time-limits daily-limit-enabled true ||
    fail G-WELLBEING-BEDTIME "could not enable daily-limit-enabled"
tuna_gsettings_set org.gnome.desktop.screen-time-limits grayscale true ||
    fail G-WELLBEING-BEDTIME "could not enable grayscale"
tuna_gsettings_set org.gnome.desktop.bedtime bedtime-hour 22 ||
    fail G-WELLBEING-BEDTIME "could not set bedtime-hour"
tuna_gsettings_set org.gnome.desktop.bedtime bedtime-minute 0 ||
    fail G-WELLBEING-BEDTIME "could not set bedtime-minute"
tuna_gsettings_set org.gnome.desktop.bedtime bedtime-enabled true ||
    fail G-WELLBEING-BEDTIME "could not enable bedtime-enabled"
sleep 1
cstate '.wellbeing_effects.desaturation == 0' "bedtime neutral on entry" 10 ||
    fail G-WELLBEING-BEDTIME "grayscale engaged immediately on bedtime entry"
if tail -c +"$((bed_enter_mark + 1))" "$LOG" | grep -q -E "Bedtime in|Time for bed"; then
    fail G-WELLBEING-BEDTIME "bedtime notice fired 2 h before bedtime"
fi

# 2) Warning 600 s before bedtime ("Bedtime in 10 Minutes").
bed_warn_mark="$(log_mark)"
wellbeing_clock "$BED_WARN"
log_wait "$bed_warn_mark" "wellbeing: limit notice .* urgency=high: Bedtime in 10 Minutes" 15 ||
    fail G-WELLBEING-BEDTIME "no 10 minute bedtime warning at 21:50"
BED_WARN_BANNER=""
end=$(($(date +%s) + 10))
while [ "$(date +%s)" -le "$end" ]; do
    if "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-bedtime-warn.json" 20 >/dev/null 2>&1; then
        if showing "$ARTIFACTS/a11y-wellbeing-bedtime-warn.json" "Bedtime in 10 Minutes"; then
            BED_WARN_BANNER=1
            break
        fi
    fi
    sleep 0.5
done
[ -n "$BED_WARN_BANNER" ] || fail G-WELLBEING-BEDTIME "no Bedtime in 10 Minutes banner"
BED_NOTICE_ID="$(tail -c +"$((bed_warn_mark + 1))" "$LOG" | sed -n 's/.*wellbeing: limit notice \([0-9]*\) posted urgency=high: Bedtime in 10 Minutes$/\1/p' | head -n1)"
[ -n "$BED_NOTICE_ID" ] || fail G-WELLBEING-BEDTIME "missing bedtime warning notice id"
cstate '.wellbeing_effects.desaturation == 0' "bedtime neutral at warning" 5 ||
    fail G-WELLBEING-BEDTIME "grayscale engaged at bedtime warning"

# 3) Reaching bedtime ("Time for bed" updating the resident in place + grayscale).
bed_reach_mark="$(log_mark)"
wellbeing_clock "$BED_REACH"
log_wait "$bed_reach_mark" "wellbeing: screen-time state LimitReached" 15 ||
    fail G-WELLBEING-BEDTIME "bedtime did not transition to LimitReached at 22:00"
log_wait "$bed_reach_mark" "wellbeing: limit notice $BED_NOTICE_ID updated urgency=high: Time for bed" 15 ||
    fail G-WELLBEING-BEDTIME "bedtime reached notice did not update in place"
log_wait "$bed_reach_mark" "wellbeing: effect grayscale=true" 15 ||
    fail G-WELLBEING-BEDTIME "bedtime did not request grayscale"
BED_REACH_BANNER=""
end=$(($(date +%s) + 10))
while [ "$(date +%s)" -le "$end" ]; do
    if "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-bedtime-reach.json" 20 >/dev/null 2>&1; then
        if showing "$ARTIFACTS/a11y-wellbeing-bedtime-reach.json" "Time for bed"; then
            BED_REACH_BANNER=1
            break
        fi
    fi
    sleep 0.5
done
[ -n "$BED_REACH_BANNER" ] || fail G-WELLBEING-BEDTIME "no Time for bed banner"
cstate '.wellbeing_effects.desaturation > 0.99' "bedtime grayscale applied" 10 ||
    fail G-WELLBEING-BEDTIME "compositor did not apply bedtime grayscale"

# 4) Leaving bedtime at 03:00 local rollover: Active, notice removed, grayscale cleared.
bed_leave_mark="$(log_mark)"
wellbeing_clock "$BED_LEAVE"
log_wait "$bed_leave_mark" "wellbeing: screen-time state Active" 15 ||
    fail G-WELLBEING-BEDTIME "bedtime did not return to Active at 03:00"
log_wait "$bed_leave_mark" "wellbeing: limit notice $BED_NOTICE_ID removed" 15 ||
    fail G-WELLBEING-BEDTIME "leaving bedtime did not remove the notice"
log_wait "$bed_leave_mark" "wellbeing: effect grayscale=false" 15 ||
    fail G-WELLBEING-BEDTIME "leaving bedtime did not clear grayscale"
cstate '.wellbeing_effects.desaturation == 0' "bedtime grayscale cleared" 10 ||
    fail G-WELLBEING-BEDTIME "compositor kept grayscale after bedtime ended"
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-bedtime-left.json" 20 ||
    fail G-WELLBEING-BEDTIME "message list dump failed after bedtime ended"
xdotool key Escape
for bed_title in "Time for bed" "Bedtime in 10 Minutes"; do
    if jq -e --arg n "$bed_title" 'any(.[]; .name == $n)' "$ARTIFACTS/a11y-wellbeing-bedtime-left.json" >/dev/null; then
        fail G-WELLBEING-BEDTIME "\"$bed_title\" outlived bedtime in the message list"
    fi
done

# 5) Combined with an earlier daily limit (20 min -> 03:20 beats 22:00 bedtime):
#    daily limit owns the warning and reached notices.
bed_dl_mark="$(log_mark)"
tuna_gsettings_set org.gnome.desktop.screen-time-limits daily-limit-seconds 1200 ||
    fail G-WELLBEING-BEDTIME "could not shorten daily-limit-seconds"
sleep 1
wellbeing_clock "$BED_DL_WARN"
log_wait "$bed_dl_mark" "wellbeing: limit notice .* urgency=high: Screen Time Limit in 10 Minutes" 15 ||
    fail G-WELLBEING-BEDTIME "earlier daily limit did not post 10 minute warning"
wellbeing_clock "$BED_DL_REACH"
log_wait "$bed_dl_mark" "wellbeing: limit notice .* updated urgency=high: Screen Time Limit Reached" 15 ||
    fail G-WELLBEING-BEDTIME "earlier daily limit did not win LimitReached"
if tail -c +"$((bed_dl_mark + 1))" "$LOG" | grep -q -E "Bedtime in|Time for bed"; then
    fail G-WELLBEING-BEDTIME "bedtime notice fired when daily limit was earlier"
fi

# Clean up: restore real wall clock and neutral settings before break gates.
tuna_gsettings_reset org.gnome.desktop.bedtime bedtime-enabled ||
    fail G-WELLBEING-BEDTIME "could not reset bedtime-enabled"
tuna_gsettings_reset org.gnome.desktop.bedtime bedtime-hour ||
    fail G-WELLBEING-BEDTIME "could not reset bedtime-hour"
tuna_gsettings_reset org.gnome.desktop.bedtime bedtime-minute ||
    fail G-WELLBEING-BEDTIME "could not reset bedtime-minute"
tuna_gsettings_reset org.gnome.desktop.screen-time-limits daily-limit-enabled ||
    fail G-WELLBEING-BEDTIME "could not reset daily-limit-enabled"
tuna_gsettings_reset org.gnome.desktop.screen-time-limits daily-limit-seconds ||
    fail G-WELLBEING-BEDTIME "could not reset daily-limit-seconds"
tuna_gsettings_reset org.gnome.desktop.screen-time-limits grayscale ||
    fail G-WELLBEING-BEDTIME "could not reset grayscale"
tuna_gsettings_set org.gnome.desktop.screen-time-limits history-enabled false ||
    fail G-WELLBEING-BEDTIME "could not clear synthetic history after bedtime gate"
end=$(($(date +%s) + 15))
while [ -f "$HISTORY_FILE" ] && [ "$(date +%s)" -le "$end" ]; do sleep 0.5; done
[ ! -f "$HISTORY_FILE" ] || fail G-WELLBEING-BEDTIME "synthetic history survived cleanup"
cstate '.wellbeing_effects.desaturation == 0' "bedtime cleanup neutral" 10 ||
    fail G-WELLBEING-BEDTIME "grayscale stayed active after bedtime cleanup"
wellbeing_clock_real
tuna_gsettings_reset org.gnome.desktop.screen-time-limits history-enabled ||
    fail G-WELLBEING-BEDTIME "could not restore history-enabled after bedtime gate"
end=$(($(date +%s) + 15))
while [ ! -s "$HISTORY_FILE" ] && [ "$(date +%s)" -le "$end" ]; do sleep 0.5; done
[ -s "$HISTORY_FILE" ] || fail G-WELLBEING-BEDTIME "real-clock history did not resume"
pass G-WELLBEING-BEDTIME "controlled clock covers entering, warning, reaching and leaving bedtime, combined with a daily limit"

# Parental session limits reach the live wellbeing consumer over the system
# bus, from AccountsService and malcontent-timerd stand-ins. Reaching the
# limit locks the screen, and until the limit is released a shield takes the
# password entry's place there; after the release the password unlocks
# (#1637). Its Ignore asks a parent for more time through timerd. While
# limits are on, reached or not, the run dialog has no internal commands.
# That the compositor also refuses a right password and logind's Unlock is
# proven in auth_owner_runtime.rs, with a logind stub: the shield takes no
# password, and there is no logind here.
MALCONTENT_CALLS="$ARTIFACTS/malcontent-calls"
: >"$MALCONTENT_CALLS"
malcontent_stub() {
    gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.tuna.Proof.Malcontent \
        --object-path /org/tuna/Proof/Malcontent --method "org.tuna.Proof.Malcontent.$1" "$2" >/dev/null ||
        fail G-WELLBEING-PARENTAL "the Malcontent stub refused $1 $2"
}
parental_locked() {
    cstate '.locked' "locked by the parental limit" 10 || fail G-WELLBEING-PARENTAL "$1"
}
# Bring the prompt up, whether the lock screen's curtain is still down or
# not. The click is clear of the shield's Ignore in the middle.
parental_lift() {
    # Motion first: the pointer may still be where the last unlock left it.
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    xdotool mousemove --window "$WID" $((WIDTH / 8)) $((HEIGHT * 3 / 4)) click 1 ||
        fail G-WELLBEING-PARENTAL "could not lift the curtain"
    sleep 1
}
# Type the right password at the lock screen.
parental_type_password() {
    parental_lift
    xdotool key ctrl+a BackSpace || fail G-WELLBEING-PARENTAL "could not clear the password entry"
    sleep 0.3
    xdotool type --delay 30 "$UNLOCK_PASSWORD" ||
        fail G-WELLBEING-PARENTAL "could not type the password"
    xdotool key Return || fail G-WELLBEING-PARENTAL "could not submit the password"
}
# The lock screen shows the parental shield and its Ignore button, and no
# password entry ($1 names the accessibility dump, $2 says when).
parental_password_entry='any(.[]; .role == "password text" and .showing)'
parental_shield_up() {
    a11y_until "$ARTIFACTS/a11y-wellbeing-parental-$1.json" \
        'any(.[]; .name == "Screen Time Limit Reached" and .showing)' ||
        fail G-WELLBEING-PARENTAL "the lock screen shows no shield $2"
    button_showing "$ARTIFACTS/a11y-wellbeing-parental-$1.json" "Ignore" ||
        fail G-WELLBEING-PARENTAL "the shield has no Ignore button $2"
    if jq -e "$parental_password_entry" "$ARTIFACTS/a11y-wellbeing-parental-$1.json" >/dev/null; then
        fail G-WELLBEING-PARENTAL "the password entry still shows $2"
    fi
}
parental_requests() { grep -c " RequestExtension login-session 0$" "$MALCONTENT_CALLS" || true; }
# timerd has been asked for more time exactly $1 times; $2 says when.
parental_requested() {
    for _ in $(seq 1 20); do
        [ "$(parental_requests)" -ge "$1" ] && break
        sleep 0.5
    done
    # A request too many may still be on its way.
    sleep 1
    [ "$(parental_requests)" -eq "$1" ] ||
        fail G-WELLBEING-PARENTAL "$(parental_requests) extension requests instead of $1 $2"
}
# While the limit is reached the shield takes even the right password: it
# neither unlocks nor presses Ignore.
parental_refused() {
    [ -n "$PAM_ON" ] || return 0
    cstate '.parental_locked' "the compositor holds the parental limit" 10 ||
        fail G-WELLBEING-PARENTAL "the reached limit did not get to the compositor"
    parental_lift
    parental_shield_up shield "at the limit"
    scrot -o "$ARTIFACTS/25a-wellbeing-parental-shield.png" >/dev/null
    parental_type_password
    sleep 1
    cstate '.locked and .parental_locked' "still locked after the password" 2 ||
        fail G-WELLBEING-PARENTAL "the right password unlocked the session at the limit"
    parental_requested 0 "after typing a password"
}
# Press Ignore as assistive technology does.
parental_ignore() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-parental-ignore.json" 20 --press "Ignore" ||
        fail G-WELLBEING-PARENTAL "could not press Ignore"
}
# Releasing the limit does not unlock the session; the password does.
parental_unlock() {
    [ -n "$PAM_ON" ] || return 0
    cstate '(.parental_locked | not)' "the parental limit released" 10 ||
        fail G-WELLBEING-PARENTAL "$1 did not release the limit in the compositor"
    sleep 1
    cstate '.locked' "still locked after the release" 2 ||
        fail G-WELLBEING-PARENTAL "$1 unlocked the session without authentication"
    parental_type_password
    cstate '(.locked | not)' "unlocked" 15 ||
        fail G-WELLBEING-PARENTAL "the password did not unlock after $1"
}
malcontent_records() { grep -c " RecordUsage login-session " "$MALCONTENT_CALLS" || true; }
# Wait until the shell has made more usage records than $1.
malcontent_recorded() {
    for _ in $(seq 1 30); do
        [ "$(malcontent_records)" -gt "$1" ] && return 0
        sleep 0.5
    done
    return 1
}
"$PY" "$ROOT/scripts/lib/tuna-malcontent-stub.py" "$MALCONTENT_CALLS" \
    >"$ARTIFACTS/malcontent-stub.log" 2>&1 &
MALCONTENT_STUB_PID=$!
for _ in $(seq 1 20); do grep -q ready "$ARTIFACTS/malcontent-stub.log" 2>/dev/null && break; sleep 0.5; done
grep -q ready "$ARTIFACTS/malcontent-stub.log" 2>/dev/null ||
    fail G-WELLBEING-PARENTAL "the AccountsService/Malcontent stub did not start"
# With limits off the shell reads the policy but never asks timerd.
for _ in $(seq 1 30); do grep -q "SessionLimits.Get LimitType" "$MALCONTENT_CALLS" && break; sleep 0.5; done
grep -q "SessionLimits.Get LimitType" "$MALCONTENT_CALLS" ||
    fail G-WELLBEING-PARENTAL "the shell did not read the session limits from AccountsService"
parental_deadline=$(( $(date +%s) + 120 ))
parental_start_mark="$(log_mark)"
# Input keeps the session active, and a minute passes on the controlled
# clock, so there is use to report once limits are on.
xdotool mousemove --window "$WID" $((WIDTH / 3 + 40)) $((HEIGHT / 2))
wellbeing_clock "$((parental_deadline - 121))"
sleep 2
wellbeing_clock "$((parental_deadline - 61))"
malcontent_stub SetSessionEnd "$parental_deadline"
sleep 1
if grep -q "GetEstimatedTimes" "$MALCONTENT_CALLS"; then
    fail G-WELLBEING-PARENTAL "the shell asked timerd for an estimate with session limits off"
fi
if grep -q "RecordUsage" "$MALCONTENT_CALLS"; then
    fail G-WELLBEING-PARENTAL "the shell recorded usage with session limits off"
fi
malcontent_stub SetLimitType 1
log_wait "$parental_start_mark" "parental state Active unlock_allowed=true" 15 ||
    fail G-WELLBEING-PARENTAL "the live shell did not consume the Malcontent estimate"
malcontent_recorded 0 ||
    fail G-WELLBEING-PARENTAL "turning session limits on did not record the login session's use"
if tail -c +"$((parental_start_mark + 1))" "$LOG" | grep -q "parental-limit notice .* Time is almost up"; then
    fail G-WELLBEING-PARENTAL "the parental warning fired before crossing 60 seconds"
fi

parental_warning_mark="$(log_mark)"
wellbeing_clock "$((parental_deadline - 59))"
log_wait "$parental_warning_mark" "parental-limit notice .* urgency=high: Time is almost up" 15 ||
    fail G-WELLBEING-PARENTAL "crossing the 60-second threshold did not post the warning"
PARENTAL_NOTICE_ID="$(tail -c +"$((parental_warning_mark + 1))" "$LOG" |
    sed -n 's/.*wellbeing: parental-limit notice \([0-9]*\) posted urgency=high: Time is almost up$/\1/p' | head -n1)"
[ -n "$PARENTAL_NOTICE_ID" ] || fail G-WELLBEING-PARENTAL "the warning was not a high-urgency notice"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-parental-warning.json" 20 ||
    fail G-WELLBEING-PARENTAL "warning accessibility dump failed"
showing "$ARTIFACTS/a11y-wellbeing-parental-warning.json" "Time is almost up" ||
    fail G-WELLBEING-PARENTAL "the warning was not shown in the live shell"

# Reaching the limit locks the session, which only pam_wrapper's password
# opens again.
if [ -n "$PAM_ON" ]; then
    # The limit locks whatever disable-lock-screen says: that key is the child's
    # own to set.
    cstate '(.locked | not)' "unlocked before the limit" 5 ||
        fail G-WELLBEING-PARENTAL "the session locked before the parental limit"
    tuna_gsettings_set org.gnome.desktop.lockdown disable-lock-screen true ||
        fail G-WELLBEING-PARENTAL "could not disable the lock screen"
    cstate '(.lock_screen_allowed | not)' "lock screen disabled" ||
        fail G-WELLBEING-PARENTAL "disable-lock-screen did not reach the compositor"
    parental_reach_mark="$(log_mark)"
    wellbeing_clock "$parental_deadline"
    log_wait "$parental_reach_mark" "parental state ParentalLimitReached unlock_allowed=false" 15 ||
        fail G-WELLBEING-PARENTAL "the live source did not enter its hard-locked state"
    log_wait "$parental_reach_mark" "parental-limit notice $PARENTAL_NOTICE_ID updated urgency=high: Session time limit reached" 15 ||
        fail G-WELLBEING-PARENTAL "reaching the deadline did not update the warning notice"
    parental_locked "disable-lock-screen kept the session open at the limit"
    parental_refused

    # Losing timerd never releases the reached limit; its return with an
    # extended estimate does.
    parental_absent_mark="$(log_mark)"
    malcontent_stub TimerPresent false
    log_wait "$parental_absent_mark" "malcontent-timerd is unavailable while session limits are enabled" 15 ||
        fail G-WELLBEING-PARENTAL "losing timerd did not log the fallback"
    parental_second_deadline=$((parental_deadline + 300))
    malcontent_stub SetSessionEnd "$parental_second_deadline"
    wellbeing_clock "$((parental_deadline + 1))"
    sleep 2
    if tail -c +"$((parental_absent_mark + 1))" "$LOG" | grep -q "parental state \|parental notice $PARENTAL_NOTICE_ID removed"; then
        fail G-WELLBEING-PARENTAL "losing timerd released the reached limit"
    fi
    parental_locked "losing timerd unlocked the session"
    parental_return_mark="$(log_mark)"
    malcontent_stub TimerPresent true
    log_wait "$parental_return_mark" "parental state Active unlock_allowed=true" 15 ||
        fail G-WELLBEING-PARENTAL "timerd's return with an extended estimate did not clear the hard lock"
    log_wait "$parental_return_mark" "parental notice $PARENTAL_NOTICE_ID removed" 15 ||
        fail G-WELLBEING-PARENTAL "timerd's return did not remove the reached notice"
    parental_unlock "timerd's return with an extended estimate"
    tuna_gsettings_reset org.gnome.desktop.lockdown disable-lock-screen ||
        fail G-WELLBEING-PARENTAL "could not reset disable-lock-screen"
    cstate '.lock_screen_allowed' "lock screen allowed again" ||
        fail G-WELLBEING-PARENTAL "resetting disable-lock-screen did not reach the compositor"

    # Move the clock to deadline $1 and wait for the reached notice and lock.
    parental_reach() {
        parental_reach_mark="$(log_mark)"
        wellbeing_clock "$1"
        log_wait "$parental_reach_mark" "parental-limit notice [0-9]* .*urgency=high: Session time limit reached" 15 ||
            fail G-WELLBEING-PARENTAL "the extended limit was not reached"
        PARENTAL_NOTICE_ID="$(tail -c +"$((parental_reach_mark + 1))" "$LOG" |
            sed -n 's/.*wellbeing: parental-limit notice \([0-9]*\) .*: Session time limit reached$/\1/p' | head -n1)"
        [ -n "$PARENTAL_NOTICE_ID" ] || fail G-WELLBEING-PARENTAL "the extended limit's reached notice has no id"
        parental_locked "reaching the extended limit did not lock the screen"
    }

    # The extended limit is enforced too. A parent's edit with limits still on
    # moves it, although only AccountsService announces the change.
    parental_reach "$parental_second_deadline"
    parental_third_deadline=$((parental_second_deadline + 300))
    parental_edit_mark="$(log_mark)"
    malcontent_stub EditPolicy "$parental_third_deadline"
    log_wait "$parental_edit_mark" "parental state Active unlock_allowed=true" 15 ||
        fail G-WELLBEING-PARENTAL "a policy edit with session limits still on did not refresh the estimate"
    log_wait "$parental_edit_mark" "parental notice $PARENTAL_NOTICE_ID removed" 15 ||
        fail G-WELLBEING-PARENTAL "the policy edit did not remove the reached notice"
    parental_unlock "the policy edit"

    # A call timerd fails to answer is neither its absence nor the last word:
    # the limit stays, and the shell asks again without another signal.
    parental_reach "$parental_third_deadline"
    parental_fourth_deadline=$((parental_third_deadline + 300))
    parental_failed_mark="$(log_mark)"
    malcontent_stub FailEstimates true
    malcontent_stub EditPolicy "$parental_fourth_deadline"
    log_wait "$parental_failed_mark" "malcontent-timerd did not give an estimate" 15 ||
        fail G-WELLBEING-PARENTAL "a failed estimate was not logged"
    sleep 1
    if tail -c +"$((parental_failed_mark + 1))" "$LOG" | grep -q "parental state \|malcontent-timerd is unavailable"; then
        fail G-WELLBEING-PARENTAL "a failed estimate was taken for an absent timerd"
    fi
    malcontent_stub FailEstimates false
    log_wait "$parental_failed_mark" "parental state Active unlock_allowed=true" 30 ||
        fail G-WELLBEING-PARENTAL "the shell did not ask timerd again after a failed call"
    parental_unlock "the retried estimate"

    # EstimatedTimesChanged extends the limit as well: at the lock screen after
    # Ignore asked a parent for more time, one request at a time, and only once
    # the parent grants it.
    parental_reach "$parental_fourth_deadline"
    parental_fifth_deadline=$((parental_fourth_deadline + 10000000))
    parental_lift
    parental_shield_up reached-again "at the extended limit"
    parental_ignore
    parental_requested 1 "after pressing Ignore"
    parental_ignore
    parental_requested 1 "after pressing Ignore again before the answer"
    parental_refusal_mark="$(log_mark)"
    malcontent_stub AnswerExtension 0
    log_wait "$parental_refusal_mark" "the request for more screen time was refused" 15 ||
        fail G-WELLBEING-PARENTAL "the shell did not take the parent's refusal"
    sleep 1
    cstate '.locked and .parental_locked' "still locked after the parent's refusal" 2 ||
        fail G-WELLBEING-PARENTAL "a refused request released the limit"
    parental_shield_up refused "after the parent's refusal"
    # From the keyboard this time: Tab, then Return.
    xdotool key Tab
    a11y_until "$ARTIFACTS/a11y-wellbeing-parental-tab.json" 'any(.[]; .name == "Ignore" and .focused)' ||
        fail G-WELLBEING-PARENTAL "Tab did not reach Ignore"
    xdotool key Return
    parental_requested 2 "after pressing Ignore again after the refusal"
    parental_extend_mark="$(log_mark)"
    malcontent_stub AnswerExtension "$parental_fifth_deadline"
    log_wait "$parental_extend_mark" "parental state Active unlock_allowed=true" 15 ||
        fail G-WELLBEING-PARENTAL "the estimated-time extension did not clear the hard lock"
    log_wait "$parental_extend_mark" "parental notice $PARENTAL_NOTICE_ID removed" 15 ||
        fail G-WELLBEING-PARENTAL "the extension did not remove the reached notice"
    a11y_until "$ARTIFACTS/a11y-wellbeing-parental-released.json" \
        "$parental_password_entry"' and (any(.[]; .name == "Screen Time Limit Reached" and .showing) | not)' ||
        fail G-WELLBEING-PARENTAL "the granted extension did not give the password entry back"
    parental_unlock "the extension"
else
    echo "tuna-gtk-shell-proof: G-WELLBEING-PARENTAL reaching the limit skipped (no pam_wrapper)"
    malcontent_stub SetSessionEnd "$((parental_deadline + 10000000))"
fi

# Usage reaches timerd without the screen-time history too: a child who
# turns it off gains no time. The deadline is far away now, and six minutes
# of use pass the five-minute checkpoint.
tuna_gsettings_set org.gnome.desktop.screen-time-limits history-enabled false ||
    fail G-WELLBEING-PARENTAL "could not turn the screen-time history off"
end=$(($(date +%s) + 15))
while [ -f "$HISTORY_FILE" ] && [ "$(date +%s)" -le "$end" ]; do sleep 0.5; done
[ ! -f "$HISTORY_FILE" ] || fail G-WELLBEING-PARENTAL "the history file outlived its setting"
xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
sleep 2
parental_records="$(malcontent_records)"
wellbeing_clock "$((parental_fourth_deadline + 360))"
malcontent_recorded "$parental_records" ||
    fail G-WELLBEING-PARENTAL "no usage was recorded with the screen-time history off"
# timerd announces new estimates after each record. With the clock still
# there is nothing new to report, so the shell must not answer with another.
sleep 1
parental_records="$(malcontent_records)"
sleep 3
[ "$(malcontent_records)" -eq "$parental_records" ] ||
    fail G-WELLBEING-PARENTAL "the shell kept recording usage with the clock still"
if grep -q "RecordUsage rejected" "$MALCONTENT_CALLS"; then
    fail G-WELLBEING-PARENTAL "the shell sent an invalid usage record"
fi

# With limits on, Alt+F2 r is an ordinary command line, as GNOME's internal
# commands are under parental controls. (G-SHELL-RESTART-IN-PLACE has it
# restart the shell without them.)
parental_shell="$(a11y_shell_pid)" || fail G-WELLBEING-PARENTAL "expected exactly one owned shell"
parental_run_mark="$(log_mark)"
xdotool key alt+F2
a11y_until "$ARTIFACTS/a11y-wellbeing-parental-run-open.json" \
    'any(.[]; .name == "Run a Command" and .showing)' ||
    fail G-WELLBEING-PARENTAL "Alt+F2 did not open the run dialog"
xdotool type --delay 30 r
xdotool key Return
log_wait "$parental_run_mark" "run dialog: internal commands are disabled by parental controls" 10 ||
    fail G-WELLBEING-PARENTAL "the run dialog did not refuse its internal command with session limits on"
a11y_until "$ARTIFACTS/a11y-wellbeing-parental-run-refused.json" \
    'any(.[]; .name == "Command not found" and .showing)' ||
    fail G-WELLBEING-PARENTAL "Alt+F2 r was not run as an ordinary command line"
[ "$(a11y_shell_pid || true)" = "$parental_shell" ] ||
    fail G-WELLBEING-PARENTAL "Alt+F2 r replaced the shell with session limits on"
if tail -c +"$((parental_run_mark + 1))" "$LOG" | grep -q "restarting in place"; then
    fail G-WELLBEING-PARENTAL "Alt+F2 r restarted the shell with session limits on"
fi
xdotool key Escape
a11y_until "$ARTIFACTS/a11y-wellbeing-parental-run-closed.json" \
    'length > 0 and (any(.[]; .name == "Run a Command" and .showing) | not)' ||
    fail G-WELLBEING-PARENTAL "Escape did not close the run dialog"
# The proof's fallback org.gnome.shell schema has no history to reset.
if gsettings list-keys org.gnome.shell | grep -qx command-history; then
    tuna_gsettings_reset org.gnome.shell command-history ||
        fail G-WELLBEING-PARENTAL "could not reset the run dialog's history"
fi

# Limits off again before the stand-ins go, so later gates see none.
parental_off_mark="$(log_mark)"
malcontent_stub SetLimitType 0
log_wait "$parental_off_mark" "parental state Disabled unlock_allowed=true" 15 ||
    fail G-WELLBEING-PARENTAL "turning session limits off did not disable the parental source"
kill "$MALCONTENT_STUB_PID" 2>/dev/null || true
wait "$MALCONTENT_STUB_PID" 2>/dev/null || true
MALCONTENT_STUB_PID=""
wellbeing_clock_real
tuna_gsettings_reset org.gnome.desktop.screen-time-limits history-enabled ||
    fail G-WELLBEING-PARENTAL "could not restore history-enabled"
end=$(($(date +%s) + 15))
while [ ! -s "$HISTORY_FILE" ] && [ "$(date +%s)" -le "$end" ]; do sleep 0.5; done
[ -s "$HISTORY_FILE" ] || fail G-WELLBEING-PARENTAL "real-clock history did not resume"
parental_lock_result="reaches the parental limit, locks the screen there also with disable-lock-screen, with a shield that takes no password and asks a parent for more time once at a time, and takes the password after the limit is released, keeps the limit without timerd, clears it on an extension, a policy edit or a retried call"
[ -n "$PAM_ON" ] || parental_lock_result="(reaching the limit not asserted: no pam_wrapper)"
pass G-WELLBEING-PARENTAL "over D-Bus the live shell records usage while limits are on, warns across 60 seconds, $parental_lock_result, and runs Alt+F2 r as an ordinary command instead of restarting"

# Break reminders with correct timing: a 10 s eyesight interval shows the
# OSD countdown, then the due notice; an idle user takes the break (fade
# request) and finishing it plays the complete sound.
wb_mark="$(wc -c <"$LOG")"
xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight interval-seconds 10
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight duration-seconds 10
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight countdown true
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight notify true
tuna_gsettings_set org.gnome.desktop.break-reminders selected-breaks "['eyesight']"
# Three keep-alives over 6 s: the user stays in the Active phase (idle
# under 10 s) while the countdown shows and the break comes due. Due is
# detected on a 2 s tick, so the last input lands 4-6 s before it: away
# enough for the banner to wait (over 1 s), present enough to be due.
sleep 2
xdotool mousemove --window "$WID" $((WIDTH / 3 + 40)) $((HEIGHT / 2))
sleep 2
xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
sleep 2
xdotool mousemove --window "$WID" $((WIDTH / 3 + 40)) $((HEIGHT / 2))
scrot "$ARTIFACTS/26a-wellbeing-countdown.png" >/dev/null
DUE_BANNER=""
end=$(($(date +%s) + 20))
while [ "$(date +%s)" -le "$end" ]; do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-break.json" 20 >/dev/null 2>&1 || continue
    if showing "$ARTIFACTS/a11y-wellbeing-break.json" "Time for an Eyesight Break"; then DUE_BANNER=1; break; fi
    sleep 2
done
[ -n "$DUE_BANNER" ] || fail G-WELLBEING-BREAK "no Time for an Eyesight Break banner"
scrot "$ARTIFACTS/26b-wellbeing-due.png" >/dev/null
tail -c +"$((wb_mark + 1))" "$LOG" | grep -q "wellbeing: countdown Break in" || fail G-WELLBEING-BREAK "no countdown OSD for the upcoming break"
# The idle user takes the 10 s break: InBreak fades, completion unfades
# and sounds. Completion lands ~20 s after selection; sleep past it.
sleep 20
end=$(($(date +%s) + 15))
until tail -c +"$((wb_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=false fade=true" || [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
tail -c +"$((wb_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=false fade=true" || fail G-WELLBEING-BREAK "no fade request while the break was taken"
tail -c +"$((wb_mark + 1))" "$LOG" | grep -q "wellbeing: break complete sound" || fail G-WELLBEING-BREAK "no complete sound when the break finished"
tail -c +"$((wb_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=false fade=false" || fail G-WELLBEING-BREAK "no unfade after the break finished"
# GNOME parity: within one break cycle the resident break notification is
# updated in place at Urgency.HIGH (notify on), never closed and reposted,
# and completing the break destroys it (removed from the list).
BREAK_LOG="$(tail -c +"$((wb_mark + 1))" "$LOG" | grep "wellbeing: break notice " | awk '{print} / removed$/{exit}' || true)"
printf '%s\n' "$BREAK_LOG" | grep -q " removed$" ||
    fail G-WELLBEING-BREAK "the completed break did not remove its notice"
BREAK_POSTS="$(printf '%s\n' "$BREAK_LOG" | grep " urgency=" || true)"
[ -n "$BREAK_POSTS" ] || fail G-WELLBEING-BREAK "no break notice posts in the shell log"
if printf '%s\n' "$BREAK_POSTS" | grep -vq " urgency=high: "; then
    fail G-WELLBEING-BREAK "a break notice with notify on was not high urgency"
fi
BREAK_IDS="$(printf '%s\n' "$BREAK_LOG" | sed -n 's/.*wellbeing: break notice \([0-9]*\) .*/\1/p' | sort -u | wc -l)"
[ "$BREAK_IDS" -eq 1 ] || fail G-WELLBEING-BREAK "one break cycle used $BREAK_IDS notifications, not one updated in place"
if [ "$(printf '%s\n' "$BREAK_POSTS" | wc -l)" -gt 1 ]; then
    printf '%s\n' "$BREAK_POSTS" | sed -n '2,$p' | grep -vq " updated urgency=" &&
        fail G-WELLBEING-BREAK "a later break notice was reposted instead of updated in place"
fi
# Leave no trace for the later gates: deselect (Disabled), reset the keys,
# clear any other notices, let the banners expire, restore the journey's DND.
tuna_gsettings_reset org.gnome.desktop.break-reminders selected-breaks
tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight interval-seconds
tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight duration-seconds
tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight countdown
tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight notify
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-list.json" 20 ||
    fail G-WELLBEING-BREAK "message list dump failed"
# The completed break's notice is destroyed, as in GNOME: not in the list.
for title in "Time for an Eyesight Break" "Eyesight Break in Progress" "Break Overdue" "Break Interrupted"; do
    if jq -e --arg n "$title" 'any(.[]; .name == $n)' "$ARTIFACTS/a11y-wellbeing-list.json" >/dev/null; then
        fail G-WELLBEING-BREAK "\"$title\" outlived the completed break in the message list"
    fi
done
# GNOME hides Clear with nothing to clear; press it only when shown.
if showing "$ARTIFACTS/a11y-wellbeing-list.json" "Clear all notifications"; then
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-cleared.json" 20 --press "Clear all notifications" ||
        fail G-WELLBEING-BREAK "could not press Clear"
fi
xdotool key Escape
xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
sleep 3
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wellbeing-quiet.json" 20 ||
    fail G-WELLBEING-BREAK "quiet dump failed"
if showing "$ARTIFACTS/a11y-wellbeing-quiet.json" "Time for an Eyesight Break"; then
    fail G-WELLBEING-BREAK "the due banner outlived the break"
fi
if showing "$ARTIFACTS/a11y-wellbeing-quiet.json" "Screen Time Limit Reached"; then
    fail G-WELLBEING-BREAK "the limit banner outlived the limit"
fi
tuna_gsettings_set org.gnome.desktop.notifications show-banners "$DND_BEFORE"
pass G-WELLBEING-BREAK "the 10 s break counts down, notifies due as one high-urgency notification updated in place, an idle take fades and sounds, and completion removes it"

# Wellbeing pixel/action proofs (#354, w3 pixel lane, proof4f hardening):
# framebuffer effects through the production path (settings ->
# tick/deadline -> 0.35 wire -> compositor FrameColor), sampled on the
# EXISTING deterministic saturated native test-client region
# (tuna-cursor-client 320x200 solid 0xff8f3fd0, same interior offsets as
# the native tuna-wellbeing-proof). Hardening over frozen 47d:
#
# - probe binding: CSTATE exposes id/app_id/application_window_id but
#   NOT pid/start, and no script-readable inventory exposes the kernel
#   client PID, so PID-from-CSTATE is never asserted. The probe is
#   bound by exact before/after unique new-map identity (one new
#   native window with the owned app_id; decoys fail closed) plus the
#   owned client's own pointer-enter handshake and /proc lifetime
#   (pid/uid/start/exe) re-checked on every gate.
# - owned-region proof: baselines must show the exact known interior
#   RGB, every capture re-checks the bound geometry, requires settled
#   overview_progress==0, and excludes actual layers geometrically.
# - frame bracketing: a CSTATE snapshot is taken BEFORE and AFTER
#   every scrot; identical manual clock + effect sample + owned
#   geometry is required or the capture is discarded and the gate
#   fails.
# - provenance: every capture carries a capture-time /proc snapshot
#   (exe byte hash + starttime + boot id); the gate requires
#   cross-capture agreement and requires the admitted binary hashes to
#   equal the live processes' exe bytes. No path-only hashing.
# - stale-press (NARROWED, do not expand): retired-UI-absence is
#   asserted only with a mandatory alive owned (--pid) AT-SPI tree and
#   zero transport errors; a dead bus or timeout FAILS the gate.
#   Delay/Skip stale checks also assert the live-press due schedule is
#   undisturbed. Callback-retirement stays explicitly UNQUALIFIED at
#   e2e (qualified at unit/GTK level elsewhere); no callback evidence
#   is claimed here.
# - neutral control: geometry/image inputs are validated before any
#   effect assertion; malformed inputs are harness errors (exit 2),
#   never passes and never pixel verdicts.
#
# Each gate records source commit, binary hashes, capture timestamps
# and animation-clock readings; missing or stale captures fail closed.
# Pixel tolerance is fixed at 2 (no widening); logs never qualify.
# Manual-clock steps never skip the 3s ramp (500ms steps). No
# old-build controls: every capture comes from this run's single
# admitted build. Issue #354 stays OPEN; nested observation pending.
WB_PROBE_PID=""
WB_SHELL_PID=""
WB_SHELL_START=""
WB_GATE=""
WB_NONCE=""
WB_DUMP_SEQ=0
WB_START=0
WB_FROZEN=0
WB_CAPS_JSONL=""
WB_STATE_JSONL=""
WB_WINDOWS_BEFORE=0

wb_proc_start_ticks() {
    "$PY" -c 'import sys
pid = sys.argv[1]
try:
    stat = open("/proc/%s/stat" % pid).read().rsplit(")", 1)[1].split()
    print(int(stat[19]))
except Exception as exc:
    print("cannot read start time of %s: %s" % (pid, exc))
    raise SystemExit(1)' "$1"
}

wb_gate_begin() {
    WB_GATE="$1"
    WB_START="$(date +%s)"
    WB_NONCE="$1-$(date +%s)-$$"
    WB_DUMP_SEQ=0
    WB_CAPS_JSONL="$ARTIFACTS/wb-$WB_GATE-captures.jsonl"
    : >"$WB_CAPS_JSONL"
    WB_STATE_JSONL="$ARTIFACTS/wb-$WB_GATE-state.jsonl"
    : >"$WB_STATE_JSONL"
    [ -x "$ARTIFACTS/cursor-client/tuna-cursor-client" ] ||
        fail "$WB_GATE" "the cursor probe build is missing"
    [ -f "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" ] ||
        fail "$WB_GATE" "the frame proof helper is missing"
    [ -f "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" ] ||
        fail "$WB_GATE" "the action proof helper is missing"
    [ -f "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" ] ||
        fail "$WB_GATE" "the probe bind helper is missing"
    if [ -z "$COMPOSITOR_PID" ] || ! kill -0 "$COMPOSITOR_PID" 2>/dev/null; then
        fail "$WB_GATE" "the compositor process went missing"
    fi
    wb_shell_matches="$(pgrep -P "$COMPOSITOR_PID" -x tuna-shell-gtk || true)"
    [ -n "$wb_shell_matches" ] ||
        fail "$WB_GATE" "no shell process under the compositor (expected exactly one)"
    [ "$(printf '%s\n' "$wb_shell_matches" | wc -l)" -eq 1 ] ||
        fail "$WB_GATE" "ambiguous shell processes under the compositor (expected exactly one)"
    WB_SHELL_PID="$wb_shell_matches"
    kill -0 "$WB_SHELL_PID" 2>/dev/null ||
        fail "$WB_GATE" "the shell process went missing"
    WB_SHELL_START="$(wb_proc_start_ticks "$WB_SHELL_PID")" ||
        fail "$WB_GATE" "the shell start time is unreadable"
    [ -n "$WB_SHELL_START" ] ||
        fail "$WB_GATE" "the shell start time is unreadable"
}

wb_stamp_dump() {
    wb_stamp_ticks="$(wb_proc_start_ticks "$WB_SHELL_PID")" || return 1
    [ "$wb_stamp_ticks" = "$WB_SHELL_START" ] || return 1
    wb_stamp_sha="$(sha256sum "$1" 2>/dev/null | cut -d' ' -f1)" || return 1
    [ -n "$wb_stamp_sha" ] || return 1
    jq -n --arg gate "$WB_GATE" --arg nonce "$WB_NONCE" \
        --argjson seq "$WB_DUMP_SEQ" --argjson pid "$WB_SHELL_PID" \
        --argjson start_ticks "$wb_stamp_ticks" \
        --argjson epoch "$(date +%s)" --arg dump_sha256 "$wb_stamp_sha" \
        '{gate:$gate,nonce:$nonce,seq:$seq,pid:$pid,start_ticks:$start_ticks,epoch:$epoch,dump_sha256:$dump_sha256}' \
        >"$1.stamp" || return 1
}

wb_dump_anchor() {
    [ "$(jq -r '.[0].process_id // "null"' "$1" 2>/dev/null)" = "$WB_SHELL_PID" ] || return 1
    jq -e 'any(.[]; .showing)' "$1" >/dev/null 2>&1 || return 1
}

wb_a11y_dump() {
    wb_dump_out="$1"
    wb_dump_timeout="$2"
    shift 2
    WB_DUMP_SEQ=$((WB_DUMP_SEQ + 1))
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk \
        "$wb_dump_out" "$wb_dump_timeout" --pid "$WB_SHELL_PID" "$@" || return $?
    wb_stamp_dump "$wb_dump_out" || return 1
    wb_dump_anchor "$wb_dump_out" || return 1
}

# Wait up to SECONDS for a wellbeing banner titled TITLE and press its BUTTON
# in the same AT-SPI pass that saw it (OUT is that pre-press tree). GNOME
# times a banner out 4 s after it shows to an active user, or 2 s after an
# away user's next input, and the shell retires its actions on expiry. A
# separate dump-then-press round trip with keep-alive input in between could
# press a banner that had already expired, so one keep-alive move per short
# step keeps the user active and the press within about a second of the
# banner showing. Waits 1.5 s after the press, like --press alone.
# Normal/high notices open collapsed, with their action row hidden. Once
# the owned title is showing, use GNOME's Super+N to expand the current
# banner before the same-pass title/action press below.
wb_press_banner() {
    wbpb_gate="$1" wbpb_out="$2" wbpb_title="$3" wbpb_button="$4"
    wbpb_until=$(($(date +%s) + $5)) wbpb_step=0
    while [ "$(date +%s)" -le "$wbpb_until" ]; do
        xdotool mousemove --window "$WID" $((WIDTH / 3 + wbpb_step % 2 * 40)) $((HEIGHT / 2)) ||
            fail "$wbpb_gate" "keep-alive failed"
        wbpb_step=$((wbpb_step + 1))
        sleep 0.5
        if wb_a11y_dump "$wbpb_out" 20 >/dev/null 2>&1 &&
            jq -e --arg title "$wbpb_title" 'any(.[]; .showing and .name == $title)' "$wbpb_out" >/dev/null; then
            xdotool key super+n || fail "$wbpb_gate" "could not expand the due banner"
            sleep 0.3
        fi
        if wb_a11y_dump "$wbpb_out" 20 --when-showing "$wbpb_title" --press "$wbpb_button" >/dev/null 2>&1; then
            WB_PRESS_EPOCH="$(date +%s)"
            sleep 1.5
            return 0
        fi
    done
    return 1
}

wb_probe_ensure() {
    if [ -n "$WB_PROBE_PID" ] && kill -0 "$WB_PROBE_PID" 2>/dev/null; then
        cstate 'any(.windows[]; .app_id == "tuna-cursor-probe")' "probe mapped" 5 ||
            fail "$WB_GATE" "the owned probe window went missing"
        "$PY" "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" check \
            --cstate "$CSTATE" --owner "$ARTIFACTS/wb-probe-owner.json" \
            --pid "$WB_PROBE_PID" ||
            fail "$WB_GATE" "the owned probe binding no longer holds (decoy, move, or client change)"
    else
        if [ -n "$WB_PROBE_PID" ]; then
            kill "$WB_PROBE_PID" 2>/dev/null || true
            wait "$WB_PROBE_PID" 2>/dev/null || true
            WB_PROBE_PID=""
        fi
        cstate 'all(.windows[]; .app_id != "tuna-cursor-probe")' "stale probe gone" 5 ||
            fail "$WB_GATE" "a stale probe map outlived its client"
        snapshot_state "$CSTATE" "$ARTIFACTS/wb-probe-before.json" ||
            fail "$WB_GATE" "compositor state missing before probe map"
        rm -f "$ARTIFACTS/wb-cursor-probe.log"
        WAYLAND_DISPLAY="$SOCKET_NAME" "$ARTIFACTS/cursor-client/tuna-cursor-client" surface 32 \
            >"$ARTIFACTS/wb-cursor-probe.log" 2>&1 &
        WB_PROBE_PID=$!
        cstate 'any(.windows[]; .app_id == "tuna-cursor-probe")' "probe mapped" ||
            fail "$WB_GATE" "the owned probe window never mapped"
        # A new window's first published rect can precede the client's
        # own size (the idle loop writes state as soon as it maps): bind
        # only once the same rect has been published three reads running.
        wb_rect_last=""
        wb_rect_same=0
        wb_rect_end=$(($(date +%s) + 10))
        while [ "$wb_rect_same" -lt 3 ]; do
            [ "$(date +%s)" -le "$wb_rect_end" ] ||
                fail "$WB_GATE" "the owned probe geometry never settled"
            wb_rect_now="$(jq -c '[.windows[] | select(.app_id == "tuna-cursor-probe") | .rect]' "$CSTATE" 2>/dev/null)" || wb_rect_now=""
            if [ -n "$wb_rect_now" ] && [ "$wb_rect_now" = "$wb_rect_last" ]; then
                wb_rect_same=$((wb_rect_same + 1))
            else
                wb_rect_same=1
                wb_rect_last="$wb_rect_now"
            fi
            sleep 0.3
        done
        snapshot_state "$CSTATE" "$ARTIFACTS/wb-probe-after.json" ||
            fail "$WB_GATE" "compositor state missing after probe map"
        "$PY" "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" bind \
            --before "$ARTIFACTS/wb-probe-before.json" \
            --after "$ARTIFACTS/wb-probe-after.json" --pid "$WB_PROBE_PID" \
            --app-id tuna-cursor-probe --out "$ARTIFACTS/wb-probe-owner.json" ||
            fail "$WB_GATE" "the owned probe map is ambiguous (decoy?) or not native"
        # Fresh-enter handshake: only our client writes this log.
        # Park away and OBSERVE the pointer outside the bound rect (an
        # actual leave, not a commanded move), record the log byte
        # offset, move onto the bound center, then require a NEW
        # complete enter strictly after the offset while the pointer
        # sits inside the bound rect; bound geometry and the
        # owned-client lifetime are pinned before and after.
        # Whole-log matching is gone, and the wait itself only
        # completes on a complete NEW record (no substring grep). The
        # outside observation runs through pointer-zone, which rejects
        # malformed pointer shapes, mistyped or non-finite coordinates
        # instead of letting jq null-ordering accept [] as outside.
        probe_center="$(jq -r '.rect | "\((.[0] + .[2] / 2) | floor) \((.[1] + .[3] / 2) | floor)"' \
            "$ARTIFACTS/wb-probe-owner.json")" ||
            fail "$WB_GATE" "the bound probe rect went missing"
        if [ -z "$probe_center" ] || [ "$probe_center" = "null null" ]; then
            fail "$WB_GATE" "the bound probe rect went missing"
        fi
        wb_bound_x="$(jq -r '.rect[0]' "$ARTIFACTS/wb-probe-owner.json")" ||
            fail "$WB_GATE" "the bound probe rect went missing"
        wb_bound_y="$(jq -r '.rect[1]' "$ARTIFACTS/wb-probe-owner.json")" ||
            fail "$WB_GATE" "the bound probe rect went missing"
        wb_bound_w="$(jq -r '.rect[2]' "$ARTIFACTS/wb-probe-owner.json")" ||
            fail "$WB_GATE" "the bound probe rect went missing"
        wb_bound_h="$(jq -r '.rect[3]' "$ARTIFACTS/wb-probe-owner.json")" ||
            fail "$WB_GATE" "the bound probe rect went missing"
        for wb_bound_v in "$wb_bound_x" "$wb_bound_y" "$wb_bound_w" "$wb_bound_h"; do
            case "$wb_bound_v" in ''|*[!0-9]*) fail "$WB_GATE" "the bound probe rect is not integer geometry" ;; esac
        done
        wb_park_x=20
        wb_park_y=$((HEIGHT - 20))
        if [ "$wb_park_x" -ge "$wb_bound_x" ] && [ "$wb_park_x" -lt "$((wb_bound_x + wb_bound_w))" ] &&
            [ "$wb_park_y" -ge "$wb_bound_y" ] && [ "$wb_park_y" -lt "$((wb_bound_y + wb_bound_h))" ]; then
            fail "$WB_GATE" "the probe covers the park corner; no leave is observable"
        fi
        xdotool mousemove --window "$WID" "$wb_park_x" "$wb_park_y" ||
            fail "$WB_GATE" "could not park the pointer for a fresh enter"
        wb_left=""
        for _ in $(seq 1 20); do
            wb_zone="$("$PY" "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" pointer-zone \
                --cstate "$CSTATE" \
                --rect "$wb_bound_x,$wb_bound_y,$wb_bound_w,$wb_bound_h" 2>/dev/null)" || { sleep 0.25; continue; }
            if [ "$wb_zone" = "outside" ]; then wb_left=1; break; fi
            sleep 0.25
        done
        if [ -z "$wb_left" ]; then
            if wb_zone_err="$("$PY" "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" pointer-zone \
                --cstate "$CSTATE" \
                --rect "$wb_bound_x,$wb_bound_y,$wb_bound_w,$wb_bound_h" 2>&1)"; then
                fail "$WB_GATE" "the pointer never left the bound rect before the enter mark"
            fi
            fail "$WB_GATE" "pointer position unusable before the enter mark: $wb_zone_err"
        fi
        kill -0 "$WB_PROBE_PID" 2>/dev/null ||
            fail "$WB_GATE" "the owned probe client died before the enter handshake"
        "$PY" "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" check \
            --cstate "$CSTATE" --owner "$ARTIFACTS/wb-probe-owner.json" \
            --pid "$WB_PROBE_PID" ||
            fail "$WB_GATE" "the owned probe binding broke before the enter handshake"
        wb_probe_start_before="$(wb_proc_start_ticks "$WB_PROBE_PID")" ||
            fail "$WB_GATE" "the owned probe start time is unreadable"
        wb_enter_mark="$(wc -c <"$ARTIFACTS/wb-cursor-probe.log")" ||
            fail "$WB_GATE" "the owned client log went missing"
        # shellcheck disable=SC2086 # two coordinates, second move after leave
        xdotool mousemove --window "$WID" $probe_center ||
            fail "$WB_GATE" "could not move onto the bound probe"
        cstate ".pointer_position != null and .pointer_position[0] >= $wb_bound_x and .pointer_position[1] >= $wb_bound_y and .pointer_position[0] < $((wb_bound_x + wb_bound_w)) and .pointer_position[1] < $((wb_bound_y + wb_bound_h))" "pointer inside the bound rect" 5 ||
            fail "$WB_GATE" "the pointer did not land inside the bound rect"
        wb_entered=""
        for _ in $(seq 1 20); do
            if "$PY" "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" fresh-enter \
                --log "$ARTIFACTS/wb-cursor-probe.log" --offset "$wb_enter_mark" >/dev/null 2>&1; then wb_entered=1; break; fi
            sleep 0.25
        done
        [ -n "$wb_entered" ] ||
            fail "$WB_GATE" "no fresh pointer enter after the offset on the bound surface"
        "$PY" "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" fresh-enter \
            --log "$ARTIFACTS/wb-cursor-probe.log" --offset "$wb_enter_mark" ||
            fail "$WB_GATE" "no fresh pointer enter strictly after the offset"
        kill -0 "$WB_PROBE_PID" 2>/dev/null ||
            fail "$WB_GATE" "the owned probe client died across the enter handshake"
        "$PY" "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" check \
            --cstate "$CSTATE" --owner "$ARTIFACTS/wb-probe-owner.json" \
            --pid "$WB_PROBE_PID" ||
            fail "$WB_GATE" "the owned probe binding broke across the enter handshake"
        wb_probe_start_after="$(wb_proc_start_ticks "$WB_PROBE_PID")" ||
            fail "$WB_GATE" "the owned probe start time is unreadable"
        [ "$wb_probe_start_after" = "$wb_probe_start_before" ] ||
            fail "$WB_GATE" "the owned probe client was replaced across the enter handshake"
    fi
    owner_rect="$(jq -c '.rect' "$ARTIFACTS/wb-probe-owner.json")" ||
        fail "$WB_GATE" "the bound probe rect went missing"
    if [ -z "$owner_rect" ] || [ "$owner_rect" = "null" ]; then
        fail "$WB_GATE" "the bound probe rect went missing"
    fi
    region_rect="$(jq -n --argjson r "$owner_rect" '[($r[0]+64),($r[1]+64),16,16]')" ||
        fail "$WB_GATE" "could not derive the sample region"
    jq -n --argjson rect "$region_rect" \
        '[{name:"wb-probe-texture",kind:"texture",rect:$rect}]' >"$ARTIFACTS/wb-regions.json" ||
        fail "$WB_GATE" "could not write the sample regions"
    xdotool mousemove --window "$WID" 20 $((HEIGHT - 20)) ||
        fail "$WB_GATE" "could not park the pointer away from the probe"
}

wb_pixel_preconditions() {
    tuna_gsettings_set org.gnome.desktop.notifications show-banners false ||
        fail "$WB_GATE" "could not hold banners back"
    [ "$(gsettings get org.gnome.desktop.notifications show-banners)" = "false" ] ||
        fail "$WB_GATE" "DND did not hold"
    cstate '.motion_policy == "full"' "full motion" ||
        fail "$WB_GATE" "motion is not full; 3s ramps do not apply"
    cstate '(.overview_open | not) and .overview_progress == 0' "settled no overview" ||
        fail "$WB_GATE" "the overview overlaps the probe or is not settled"
    cstate 'all(.layers[]; .namespace != "tuna-shell-switcher")' "no switcher" ||
        fail "$WB_GATE" "a switcher popup overlaps the probe"
    cstate '.wellbeing_effects.desaturation == 0 and .wellbeing_effects.brightness == 1' "neutral" ||
        fail "$WB_GATE" "effects are not neutral at gate start"
}

# The shell logs its request before the compositor applies it, and CSTATE
# publishes the applied effects BEFORE rendering/submitting the next frame.
# Observe neutral, then a strictly later submitted frame at the same frozen
# animation time before taking the single-shot pixel proof. Waiting for state
# alone can still capture the old faded framebuffer (installed CI 39247011409).
# The clock never advances here: a real fade-out cannot finish and still fails.
wb_await_off() {
    cstate '.wellbeing_effects.desaturation == 0 and .wellbeing_effects.brightness == 1 and .wellbeing_effects.animating == false' \
        "compositor applied the disable" 5 ||
        fail "$1" "the compositor never reached neutral on the frozen clock (fade-out found)"
    wb_off_sample="$(jq -ce '
        select(.animation_clock_manual == true) |
        [.animation_clock_ms, .rendered_frames] |
        select(all(.[]; type == "number" and . >= 0 and . == floor))
    ' "$CSTATE")" ||
        fail "$1" "disable needs a typed frozen clock and submitted-frame counter"
    wb_off_clock="$(printf '%s\n' "$wb_off_sample" | jq '.[0]')"
    wb_off_frame="$(printf '%s\n' "$wb_off_sample" | jq '.[1]')"
    cstate ".animation_clock_manual == true and .animation_clock_ms == $wb_off_clock and (.rendered_frames | type) == \"number\" and .rendered_frames > $wb_off_frame and .rendered_frames == (.rendered_frames | floor) and .wellbeing_effects.desaturation == 0 and .wellbeing_effects.brightness == 1 and .wellbeing_effects.animating == false" \
        "neutral frame submitted on the frozen clock" 5 ||
        fail "$1" "no neutral frame was submitted on the unchanged frozen clock"
}

wb_capture() {
    label="$1"
    cstate '.animation_clock_manual == true and (.animation_clock_ms | type) == "number" and .animation_clock_ms >= 0 and .animation_clock_ms == (.animation_clock_ms | floor)' "manual capture clock" ||
        fail "$WB_GATE" "pixel capture $label requires a typed manual animation clock"
    png="$ARTIFACTS/wb-$label.png"
    cstate_before="$ARTIFACTS/wb-$label-cstate-before.json"
    cstate_after="$ARTIFACTS/wb-$label-cstate-after.json"
    proc_before_file="$ARTIFACTS/wb-$label-proc-before.json"
    proc_after_file="$ARTIFACTS/wb-$label-proc-after.json"
    snapshot_state "$CSTATE" "$cstate_before" || fail "$WB_GATE" "compositor state missing before $label"
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" proc-snapshot \
        --probe "$WB_PROBE_PID" --compositor "$COMPOSITOR_PID" --shell "$WB_SHELL_PID" \
        >"$proc_before_file" ||
        fail "$WB_GATE" "capture-time process snapshot failed before $label"
    scrot "$png" >/dev/null || fail "$WB_GATE" "scrot failed for $label"
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" proc-snapshot \
        --probe "$WB_PROBE_PID" --compositor "$COMPOSITOR_PID" --shell "$WB_SHELL_PID" \
        >"$proc_after_file" ||
        fail "$WB_GATE" "capture-time process snapshot failed after $label"
    snapshot_state "$CSTATE" "$cstate_after" || fail "$WB_GATE" "compositor state missing after $label"
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" proc-sandwich \
        --before "$proc_before_file" --after "$proc_after_file" --label "$label" ||
        fail "$WB_GATE" "a capture-time process was replaced across $label"
    proc_json="$(cat "$proc_after_file")" ||
        fail "$WB_GATE" "capture-time process snapshot unreadable for $label"
    proc_before_json="$(cat "$proc_before_file")" ||
        fail "$WB_GATE" "capture-time process snapshot unreadable for $label"
    clk="$(jq -r '.animation_clock_ms // "null"' "$cstate_after")" ||
        fail "$WB_GATE" "clock unreadable after $label"
    epoch="$(date +%s)"
    iso="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    jq -n -c --arg label "$label" --arg image "$png" \
        --arg before "$cstate_before" --arg after "$cstate_after" \
        --argjson clock "$clk" --argjson epoch "$epoch" --arg iso "$iso" \
        --argjson proc "$proc_json" --argjson proc_before "$proc_before_json" \
        '{label:$label,image:$image,cstate_before:$before,cstate_after:$after,clock_ms:$clock,epoch:$epoch,iso:$iso,proc:$proc,proc_before:$proc_before}' \
        >>"$WB_CAPS_JSONL" || fail "$WB_GATE" "could not record $label"
}

# Live Delay/Skip schedules use wall time. Freeze only their resulting pixel
# capture, then restore wall time before the next action or cleanup.
wb_capture_after_live_action() {
    anim_clock 0
    cstate '.animation_clock_manual' "frozen capture clock" ||
        fail "$WB_GATE" "the clock did not freeze for the live-action capture"
    wb_capture "$1" || fail "$WB_GATE" "live-action pixel capture failed"
    rm -f "$TUNA_ANIMATION_CLOCK"
    cstate '.animation_clock_manual | not' "real clock" ||
        fail "$WB_GATE" "real time did not resume after the live-action capture"
}

wb_state_capture() {
    label="$1"
    cstate_before="$ARTIFACTS/wb-$label-cstate-before.json"
    cstate_after="$ARTIFACTS/wb-$label-cstate-after.json"
    proc_before_file="$ARTIFACTS/wb-$label-proc-before.json"
    proc_after_file="$ARTIFACTS/wb-$label-proc-after.json"
    snapshot_state "$CSTATE" "$cstate_before" || fail "$WB_GATE" "compositor state missing before $label"
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" proc-snapshot \
        --probe "$WB_PROBE_PID" --compositor "$COMPOSITOR_PID" --shell "$WB_SHELL_PID" \
        >"$proc_before_file" ||
        fail "$WB_GATE" "capture-time process snapshot failed before $label"
    snapshot_state "$CSTATE" "$cstate_after" || fail "$WB_GATE" "compositor state missing after $label"
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" proc-snapshot \
        --probe "$WB_PROBE_PID" --compositor "$COMPOSITOR_PID" --shell "$WB_SHELL_PID" \
        >"$proc_after_file" ||
        fail "$WB_GATE" "capture-time process snapshot failed after $label"
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" proc-sandwich \
        --before "$proc_before_file" --after "$proc_after_file" --label "$label" ||
        fail "$WB_GATE" "a capture-time process was replaced across $label"
    proc_json="$(cat "$proc_after_file")" ||
        fail "$WB_GATE" "capture-time process snapshot unreadable for $label"
    proc_before_json="$(cat "$proc_before_file")" ||
        fail "$WB_GATE" "capture-time process snapshot unreadable for $label"
    epoch="$(date +%s)"
    iso="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    jq -n -c --arg label "$label" \
        --arg before "$cstate_before" --arg after "$cstate_after" \
        --argjson epoch "$epoch" --arg iso "$iso" \
        --argjson proc "$proc_json" --argjson proc_before "$proc_before_json" \
        '{label:$label,cstate_before:$before,cstate_after:$after,epoch:$epoch,iso:$iso,proc:$proc,proc_before:$proc_before}' \
        >>"$WB_STATE_JSONL" || fail "$WB_GATE" "could not record $label"
}

wb_provenance_finish() {
    comp_bin="$(readlink -f "/proc/$COMPOSITOR_PID/exe")"
    [ -n "$comp_bin" ] || fail "$WB_GATE" "the compositor binary went missing"
    kill -0 "$WB_SHELL_PID" 2>/dev/null || fail "$WB_GATE" "the shell process went missing"
    shell_bin="$(readlink -f "/proc/$WB_SHELL_PID/exe")"
    [ -n "$shell_bin" ] || fail "$WB_GATE" "the shell binary went missing"
    jq -n --arg c "$comp_bin" --arg s "$shell_bin" \
        --arg p "$ARTIFACTS/cursor-client/tuna-cursor-client" \
        --arg f "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" \
        --arg a "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" \
        --arg b "$ROOT/scripts/lib/tuna-wellbeing-probe-bind.py" \
        '{compositor:$c,shell:$s,probe:$p,frame_helper:$f,action_helper:$a,bind_helper:$b}' \
        >"$ARTIFACTS/wb-$WB_GATE-binaries.json"
    jq -s '.' "$WB_CAPS_JSONL" >"$ARTIFACTS/wb-$WB_GATE-captures.json"
    jq -s '.' "$WB_STATE_JSONL" >"$ARTIFACTS/wb-$WB_GATE-state-captures.json"
    commit="$(git -C "$ROOT" rev-parse HEAD)"
    [ -n "$commit" ] || fail "$WB_GATE" "source commit missing"
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" provenance \
        --gate "$WB_GATE" --source-commit "$commit" \
        --binaries "$ARTIFACTS/wb-$WB_GATE-binaries.json" \
        --captures "$ARTIFACTS/wb-$WB_GATE-captures.json" \
        --state-captures "$ARTIFACTS/wb-$WB_GATE-state-captures.json" \
        --owner "$ARTIFACTS/wb-probe-owner.json" \
        --regions "$ARTIFACTS/wb-regions.json" \
        --gate-start "$WB_START" \
        --output "$ARTIFACTS/wb-$WB_GATE-provenance.json" ||
        fail "$WB_GATE" "provenance failed to close"
    if [ -s "$WB_STATE_JSONL" ]; then
        echo "tuna-gtk-shell-proof: $WB_GATE state-only evidence: $(jq -r '[.[].label] | join(", ")' "$ARTIFACTS/wb-$WB_GATE-state-captures.json")"
    fi
}

wb_step_ramp() {
    prefix="$1"
    file_base="$2"
    for step in 0 500 1000 1500 2000 2500 3000; do
        anim_clock $((file_base + step))
        cstate ".animation_clock_manual and .animation_clock_ms == $((WB_FROZEN + file_base + step))" \
            "$prefix at $step ms" ||
            fail "$WB_GATE" "the manual clock did not reach $((file_base + step))ms"
        sleep 0.5
        wb_capture "$prefix-$step"
    done
}

wb_limit_cleanup() {
    wb_mark="$(wc -c <"$LOG")"
    tuna_gsettings_reset org.gnome.desktop.screen-time-limits daily-limit-enabled ||
        fail "$WB_GATE" "could not reset the daily limit"
    tuna_gsettings_reset org.gnome.desktop.screen-time-limits daily-limit-seconds ||
        fail "$WB_GATE" "could not reset the limit seconds"
    end=$(($(date +%s) + 15))
    until tail -c +"$((wb_mark + 1))" "$LOG" | grep -q "wellbeing: screen-time state Active" ||
        [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
    tail -c +"$((wb_mark + 1))" "$LOG" | grep -q "wellbeing: screen-time state Active" ||
        fail "$WB_GATE" "the tracker did not return to Active"
}

wb_break_cleanup() {
    tuna_gsettings_reset org.gnome.desktop.break-reminders selected-breaks ||
        fail "$WB_GATE" "could not deselect breaks"
    tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight interval-seconds ||
        fail "$WB_GATE" "could not reset the break interval"
    tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight duration-seconds ||
        fail "$WB_GATE" "could not reset the break duration"
    tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight delay-seconds ||
        fail "$WB_GATE" "could not reset the break delay"
    tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight countdown ||
        fail "$WB_GATE" "could not reset the countdown"
    tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight fade-screen ||
        fail "$WB_GATE" "could not reset fade-screen"
    tuna_gsettings_reset org.gnome.desktop.break-reminders.eyesight lock-screen ||
        fail "$WB_GATE" "could not reset lock-screen"
    open_calendar
    # Disabling reminders destroys the break notice (GNOME), so the list
    # may be empty and Clear hidden; press it only when shown.
    wb_a11y_dump "$ARTIFACTS/a11y-wb-$WB_GATE-list.json" 20 ||
        fail "$WB_GATE" "message list dump failed"
    if showing "$ARTIFACTS/a11y-wb-$WB_GATE-list.json" "Clear all notifications"; then
        wb_a11y_dump "$ARTIFACTS/a11y-wb-$WB_GATE-cleared.json" 20 --press "Clear all notifications" ||
            fail "$WB_GATE" "could not press Clear"
    fi
    xdotool key Escape || fail "$WB_GATE" "could not close the calendar"
    xdotool mousemove --window "$WID" 20 $((HEIGHT - 20)) ||
        fail "$WB_GATE" "could not park the pointer"
    sleep 3
    wb_a11y_dump "$ARTIFACTS/a11y-wb-$WB_GATE-quiet.json" 20 ||
        fail "$WB_GATE" "quiet dump failed"
    if showing "$ARTIFACTS/a11y-wb-$WB_GATE-quiet.json" "Time for an Eyesight Break"; then
        fail "$WB_GATE" "a break banner outlived cleanup"
    fi
    if showing "$ARTIFACTS/a11y-wb-$WB_GATE-quiet.json" "Screen Time Limit Reached"; then
        fail "$WB_GATE" "a limit banner outlived cleanup"
    fi
}

# Gray-only: daily limit -> screen tick -> 0.35 grayscale -> desaturation
# 1.0, 3s EASE_OUT_QUAD entry, immediate disable on Active.
wb_gate_begin G-WELLBEING-PIXEL-GRAY
WB_WINDOWS_BEFORE="$(jq '.windows | length' "$CSTATE")"
wb_probe_ensure
wb_pixel_preconditions
# Freeze before the baseline: bracketed captures require identical
# typed manual-clock samples, and real time reports ms null.
anim_clock 0
cstate '.animation_clock_manual' "frozen clock" ||
    fail G-WELLBEING-PIXEL-GRAY "the clock file did not freeze animation time"
WB_FROZEN="$(jq -r '.animation_clock_ms' "$CSTATE")"
wb_capture gray-baseline
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" owned-interior \
    --image "$ARTIFACTS/wb-gray-baseline.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --rgb 143,63,208 \
    --cstate-before "$ARTIFACTS/wb-gray-baseline-cstate-before.json" \
    --cstate-after "$ARTIFACTS/wb-gray-baseline-cstate-after.json" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-gray-baseline-check.json" ||
    fail G-WELLBEING-PIXEL-GRAY "baseline is not the live owned probe interior (overlap?)"
gray_mark="$(wc -c <"$LOG")"
tuna_gsettings_set org.gnome.desktop.screen-time-limits grayscale true ||
    fail G-WELLBEING-PIXEL-GRAY "could not set grayscale"
tuna_gsettings_set org.gnome.desktop.screen-time-limits daily-limit-seconds 10 ||
    fail G-WELLBEING-PIXEL-GRAY "could not set the daily limit"
tuna_gsettings_set org.gnome.desktop.screen-time-limits daily-limit-enabled true ||
    fail G-WELLBEING-PIXEL-GRAY "could not enable the daily limit"
end=$(($(date +%s) + 25))
until tail -c +"$((gray_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=true fade=false" ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
tail -c +"$((gray_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=true fade=false" ||
    fail G-WELLBEING-PIXEL-GRAY "no grayscale request reached the 0.35 wire"
wb_step_ramp gray-ramp 0
jq -s '[.[] | select(.label | startswith("gray-ramp-"))]' "$WB_CAPS_JSONL" \
    >"$ARTIFACTS/wb-gray-ramp-captures.json"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" ramp \
    --baseline "$ARTIFACTS/wb-gray-baseline.png" \
    --captures "$ARTIFACTS/wb-gray-ramp-captures.json" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --grayscale true --fade false \
    --start-clock-ms "$((WB_FROZEN + 0))" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-gray-ramp-check.json" ||
    fail G-WELLBEING-PIXEL-GRAY "the gray ramp diverged from 3s EASE_OUT_QUAD to 1.0"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" negative-neutral \
    --baseline "$ARTIFACTS/wb-gray-baseline.png" \
    --neutral "$ARTIFACTS/wb-gray-baseline.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --desaturation 1 --brightness 1 ||
    fail G-WELLBEING-PIXEL-GRAY "neutral passed the gray assertion (weak test)"
wb_limit_cleanup
wb_await_off G-WELLBEING-PIXEL-GRAY
wb_capture gray-off
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" immediate-off \
    --baseline "$ARTIFACTS/wb-gray-baseline.png" \
    --current "$ARTIFACTS/wb-gray-off.png" \
    --cstate-before "$ARTIFACTS/wb-gray-off-cstate-before.json" \
    --cstate-after "$ARTIFACTS/wb-gray-off-cstate-after.json" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --clock-ms "$((WB_FROZEN + 3000))" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-gray-off-check.json" ||
    fail G-WELLBEING-PIXEL-GRAY "disable was not immediate (fade-out found)"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '(.animation_clock_manual | not) and .wellbeing_effects.desaturation == 0 and .wellbeing_effects.brightness == 1' "real neutral" ||
    fail G-WELLBEING-PIXEL-GRAY "real time did not resume neutral"
wb_provenance_finish
pass G-WELLBEING-PIXEL-GRAY "gray-only pixels ease 3s EASE_OUT_QUAD to full desaturation and disable immediately"

# Fade-only: break idle take -> 2s tick -> 0.35 fade -> brightness 0.6,
# 3s EASE_OUT_QUAD entry, immediate disable on Disabled.
wb_gate_begin G-WELLBEING-PIXEL-FADE
wb_probe_ensure
wb_pixel_preconditions
# Freeze before the baseline: bracketed captures require identical
# typed manual-clock samples, and real time reports ms null.
anim_clock 0
cstate '.animation_clock_manual' "frozen clock" ||
    fail G-WELLBEING-PIXEL-FADE "the clock file did not freeze animation time"
WB_FROZEN="$(jq -r '.animation_clock_ms' "$CSTATE")"
wb_capture fade-baseline
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" owned-interior \
    --image "$ARTIFACTS/wb-fade-baseline.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --rgb 143,63,208 \
    --cstate-before "$ARTIFACTS/wb-fade-baseline-cstate-before.json" \
    --cstate-after "$ARTIFACTS/wb-fade-baseline-cstate-after.json" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-fade-baseline-check.json" ||
    fail G-WELLBEING-PIXEL-FADE "baseline is not the live owned probe interior (overlap?)"
fade_mark="$(wc -c <"$LOG")"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight interval-seconds 10 ||
    fail G-WELLBEING-PIXEL-FADE "could not set the break interval"
# The break must outlive the whole seven-step ramp: each capture takes
# seconds of wall time in the journey lane, so the ramp runs ~90s from
# the break firing to the last capture while the break lasts only 60s.
# The break then ends mid-ramp, the fade switches off, and the 2000ms
# sample reads brightness 1.0 instead of 0.6444 (setup, not tolerance).
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight duration-seconds 300 ||
    fail G-WELLBEING-PIXEL-FADE "could not set the break duration"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight countdown false ||
    fail G-WELLBEING-PIXEL-FADE "could not silence the countdown OSD"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight fade-screen true ||
    fail G-WELLBEING-PIXEL-FADE "could not set fade-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight lock-screen false ||
    fail G-WELLBEING-PIXEL-FADE "could not clear lock-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders selected-breaks "['eyesight']" ||
    fail G-WELLBEING-PIXEL-FADE "could not select the eyesight break"
sleep 15
end=$(($(date +%s) + 15))
until tail -c +"$((fade_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=false fade=true" ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
tail -c +"$((fade_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=false fade=true" ||
    fail G-WELLBEING-PIXEL-FADE "no fade request reached the 0.35 wire"
wb_step_ramp fade-ramp 0
jq -s '[.[] | select(.label | startswith("fade-ramp-"))]' "$WB_CAPS_JSONL" \
    >"$ARTIFACTS/wb-fade-ramp-captures.json"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" ramp \
    --baseline "$ARTIFACTS/wb-fade-baseline.png" \
    --captures "$ARTIFACTS/wb-fade-ramp-captures.json" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --grayscale false --fade true \
    --start-clock-ms "$((WB_FROZEN + 0))" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-fade-ramp-check.json" ||
    fail G-WELLBEING-PIXEL-FADE "the fade ramp diverged from 3s EASE_OUT_QUAD to 0.6"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" negative-neutral \
    --baseline "$ARTIFACTS/wb-fade-baseline.png" \
    --neutral "$ARTIFACTS/wb-fade-baseline.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --desaturation 0 --brightness 0.6 ||
    fail G-WELLBEING-PIXEL-FADE "neutral passed the fade assertion (weak test)"
fade_off_mark="$(wc -c <"$LOG")"
tuna_gsettings_reset org.gnome.desktop.break-reminders selected-breaks ||
    fail G-WELLBEING-PIXEL-FADE "could not deselect breaks"
end=$(($(date +%s) + 15))
until tail -c +"$((fade_off_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=false fade=false" ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
tail -c +"$((fade_off_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=false fade=false" ||
    fail G-WELLBEING-PIXEL-FADE "no unfade after deselect"
wb_await_off G-WELLBEING-PIXEL-FADE
wb_capture fade-off
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" immediate-off \
    --baseline "$ARTIFACTS/wb-fade-baseline.png" \
    --current "$ARTIFACTS/wb-fade-off.png" \
    --cstate-before "$ARTIFACTS/wb-fade-off-cstate-before.json" \
    --cstate-after "$ARTIFACTS/wb-fade-off-cstate-after.json" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --clock-ms "$((WB_FROZEN + 3000))" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-fade-off-check.json" ||
    fail G-WELLBEING-PIXEL-FADE "disable was not immediate (fade-out found)"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '(.animation_clock_manual | not) and .wellbeing_effects.desaturation == 0 and .wellbeing_effects.brightness == 1' "real neutral" ||
    fail G-WELLBEING-PIXEL-FADE "real time did not resume neutral"
wb_break_cleanup
wb_provenance_finish
pass G-WELLBEING-PIXEL-FADE "fade-only pixels ease 3s EASE_OUT_QUAD to brightness 0.6 and disable immediately"

# Both-on: gray ramp settles first, then fade ramps while gray stays at
# 1.0 (independent 0.35 starts); endpoint is 1.0/0.6, disable immediate.
wb_gate_begin G-WELLBEING-PIXEL-BOTH
wb_probe_ensure
wb_pixel_preconditions
# Freeze before the baseline: bracketed captures require identical
# typed manual-clock samples, and real time reports ms null.
anim_clock 0
cstate '.animation_clock_manual' "frozen clock" ||
    fail G-WELLBEING-PIXEL-BOTH "the clock file did not freeze animation time"
WB_FROZEN="$(jq -r '.animation_clock_ms' "$CSTATE")"
wb_capture both-baseline
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" owned-interior \
    --image "$ARTIFACTS/wb-both-baseline.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --rgb 143,63,208 \
    --cstate-before "$ARTIFACTS/wb-both-baseline-cstate-before.json" \
    --cstate-after "$ARTIFACTS/wb-both-baseline-cstate-after.json" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-both-baseline-check.json" ||
    fail G-WELLBEING-PIXEL-BOTH "baseline is not the live owned probe interior (overlap?)"
both_gray_mark="$(wc -c <"$LOG")"
tuna_gsettings_set org.gnome.desktop.screen-time-limits grayscale true ||
    fail G-WELLBEING-PIXEL-BOTH "could not set grayscale"
tuna_gsettings_set org.gnome.desktop.screen-time-limits daily-limit-seconds 10 ||
    fail G-WELLBEING-PIXEL-BOTH "could not set the daily limit"
tuna_gsettings_set org.gnome.desktop.screen-time-limits daily-limit-enabled true ||
    fail G-WELLBEING-PIXEL-BOTH "could not enable the daily limit"
end=$(($(date +%s) + 25))
until tail -c +"$((both_gray_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=true fade=false" ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
tail -c +"$((both_gray_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=true fade=false" ||
    fail G-WELLBEING-PIXEL-BOTH "no grayscale request reached the 0.35 wire"
wb_step_ramp both-gray 0
jq -s '[.[] | select(.label | startswith("both-gray-"))]' "$WB_CAPS_JSONL" \
    >"$ARTIFACTS/wb-both-gray-captures.json"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" ramp \
    --baseline "$ARTIFACTS/wb-both-baseline.png" \
    --captures "$ARTIFACTS/wb-both-gray-captures.json" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --grayscale true --fade false \
    --start-clock-ms "$((WB_FROZEN + 0))" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-both-gray-check.json" ||
    fail G-WELLBEING-PIXEL-BOTH "the gray phase diverged from 3s EASE_OUT_QUAD"
both_fade_mark="$(wc -c <"$LOG")"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight interval-seconds 10 ||
    fail G-WELLBEING-PIXEL-BOTH "could not set the break interval"
# The break must outlive the whole seven-step fade ramp, as in the
# fade-only gate: the ramp runs ~90s of wall time from the break firing
# to the last capture, so a 60s break ends mid-ramp and the 2000ms
# sample reads brightness 1.0 instead of 0.6444 (setup, not tolerance).
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight duration-seconds 300 ||
    fail G-WELLBEING-PIXEL-BOTH "could not set the break duration"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight countdown false ||
    fail G-WELLBEING-PIXEL-BOTH "could not silence the countdown OSD"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight fade-screen true ||
    fail G-WELLBEING-PIXEL-BOTH "could not set fade-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight lock-screen false ||
    fail G-WELLBEING-PIXEL-BOTH "could not clear lock-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders selected-breaks "['eyesight']" ||
    fail G-WELLBEING-PIXEL-BOTH "could not select the eyesight break"
sleep 15
end=$(($(date +%s) + 15))
until tail -c +"$((both_fade_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=true fade=true" ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
tail -c +"$((both_fade_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=true fade=true" ||
    fail G-WELLBEING-PIXEL-BOTH "no combined request reached the 0.35 wire"
wb_step_ramp both-fade 3000
jq -s '[.[] | select(.label | startswith("both-fade-"))]' "$WB_CAPS_JSONL" \
    >"$ARTIFACTS/wb-both-fade-captures.json"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" ramp \
    --baseline "$ARTIFACTS/wb-both-baseline.png" \
    --captures "$ARTIFACTS/wb-both-fade-captures.json" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --grayscale settled --fade true \
    --start-clock-ms "$((WB_FROZEN + 3000))" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-both-fade-check.json" ||
    fail G-WELLBEING-PIXEL-BOTH "the fade phase diverged while gray stayed settled"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" negative-neutral \
    --baseline "$ARTIFACTS/wb-both-baseline.png" \
    --neutral "$ARTIFACTS/wb-both-baseline.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --desaturation 1 --brightness 0.6 ||
    fail G-WELLBEING-PIXEL-BOTH "neutral passed the combined assertion (weak test)"
wb_limit_cleanup
both_off_mark="$(wc -c <"$LOG")"
tuna_gsettings_reset org.gnome.desktop.break-reminders selected-breaks ||
    fail G-WELLBEING-PIXEL-BOTH "could not deselect breaks"
end=$(($(date +%s) + 15))
until tail -c +"$((both_off_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=false fade=false" ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 1; done
tail -c +"$((both_off_mark + 1))" "$LOG" | grep -q "wellbeing: effect grayscale=false fade=false" ||
    fail G-WELLBEING-PIXEL-BOTH "no combined unfade after reset"
wb_await_off G-WELLBEING-PIXEL-BOTH
wb_capture both-off
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" immediate-off \
    --baseline "$ARTIFACTS/wb-both-baseline.png" \
    --current "$ARTIFACTS/wb-both-off.png" \
    --cstate-before "$ARTIFACTS/wb-both-off-cstate-before.json" \
    --cstate-after "$ARTIFACTS/wb-both-off-cstate-after.json" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --clock-ms "$((WB_FROZEN + 6000))" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-both-off-check.json" ||
    fail G-WELLBEING-PIXEL-BOTH "combined disable was not immediate (fade-out found)"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '(.animation_clock_manual | not) and .wellbeing_effects.desaturation == 0 and .wellbeing_effects.brightness == 1' "real neutral" ||
    fail G-WELLBEING-PIXEL-BOTH "real time did not resume neutral"
wb_break_cleanup
wb_provenance_finish
pass G-WELLBEING-PIXEL-BOTH "combined pixels settle at desaturation 1.0 and brightness 0.6 and disable immediately"

# Reset-to-neutral: with no effects desired, stepped animation time stays
# neutral (immediate disable leaves no restore fade behind).
wb_gate_begin G-WELLBEING-PIXEL-RESET
wb_probe_ensure
wb_pixel_preconditions
# Freeze before the baseline: bracketed captures require identical
# typed manual-clock samples, and real time reports ms null.
anim_clock 0
cstate '.animation_clock_manual' "frozen clock" ||
    fail G-WELLBEING-PIXEL-RESET "the clock file did not freeze animation time"
WB_FROZEN="$(jq -r '.animation_clock_ms' "$CSTATE")"
wb_capture reset-baseline
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" owned-interior \
    --image "$ARTIFACTS/wb-reset-baseline.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --rgb 143,63,208 \
    --cstate-before "$ARTIFACTS/wb-reset-baseline-cstate-before.json" \
    --cstate-after "$ARTIFACTS/wb-reset-baseline-cstate-after.json" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-reset-baseline-check.json" ||
    fail G-WELLBEING-PIXEL-RESET "baseline is not the live owned probe interior (overlap?)"
wb_step_ramp reset-neutral 0
jq -s '[.[] | select(.label | startswith("reset-neutral-"))]' "$WB_CAPS_JSONL" \
    >"$ARTIFACTS/wb-reset-ramp-captures.json"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" ramp \
    --baseline "$ARTIFACTS/wb-reset-baseline.png" \
    --captures "$ARTIFACTS/wb-reset-ramp-captures.json" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --grayscale false --fade false \
    --start-clock-ms "$((WB_FROZEN + 0))" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-reset-ramp-check.json" ||
    fail G-WELLBEING-PIXEL-RESET "neutral did not hold across stepped time"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '(.animation_clock_manual | not) and .wellbeing_effects.desaturation == 0 and .wellbeing_effects.brightness == 1' "real neutral" ||
    fail G-WELLBEING-PIXEL-RESET "real time did not resume neutral"
wb_provenance_finish
pass G-WELLBEING-PIXEL-RESET "reset-to-neutral holds across stepped animation time with no restore fade"

# Take-with-lock: an ACTUAL Take press on the due banner locks the session
# (lock-screen toggle on). Without pam_wrapper the session could not
# unlock to continue, so the gate records infeasible evidence and skips
# exactly like G-UNLOCK; it never passes weakly.
wb_gate_begin G-WELLBEING-ACTION-TAKE-LOCK
if [ -z "$PAM_ON" ]; then
    jq -n --arg reason "no pam_wrapper: locking would strand the journey (G-UNLOCK also skips)" \
        '{gate:"G-WELLBEING-ACTION-TAKE-LOCK",verdict:"infeasible",reason:$reason}' \
        >"$ARTIFACTS/wb-G-WELLBEING-ACTION-TAKE-LOCK-infeasible.json"
    echo "tuna-gtk-shell-proof: G-WELLBEING-ACTION-TAKE-LOCK skipped (no pam_wrapper)"
else
    # The probe is ensured (not sampled) so capture-time provenance binds
    # the same three processes in every gate.
    wb_probe_ensure
    tuna_gsettings_set org.gnome.desktop.notifications show-banners true ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not show banners"
    cstate '(.overview_open | not)' "no overview" ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "the overview is open"
    tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight interval-seconds 10 ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not set the break interval"
    tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight duration-seconds 10 ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not set the break duration"
    tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight countdown false ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not silence the countdown OSD"
    tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight fade-screen false ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not clear fade-screen"
    tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight lock-screen true ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not set lock-screen"
    tuna_gsettings_set org.gnome.desktop.break-reminders selected-breaks "['eyesight']" ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not select the eyesight break"
    wb_press_banner G-WELLBEING-ACTION-TAKE-LOCK "$ARTIFACTS/a11y-wb-take-lock-due.json" \
        "Time for an Eyesight Break" Take 25 ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "no due banner to take"
    cstate '.locked' "locked" 10 ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "Take did not lock the session"
    wb_state_capture take-lock-locked
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" locked-state \
        --cstate-before "$ARTIFACTS/wb-take-lock-locked-cstate-before.json" \
        --cstate-after "$ARTIFACTS/wb-take-lock-locked-cstate-after.json" \
        --proc-before "$ARTIFACTS/wb-take-lock-locked-proc-before.json" \
        --proc-after "$ARTIFACTS/wb-take-lock-locked-proc-after.json" \
        --label take-lock-locked ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "lock not observed in state (full typed presence, redaction, sandwich)"
    snapshot_state "$CSTATE" "$ARTIFACTS/wb-take-lock-stale-before.json"
    stale_code=0
    wb_a11y_dump "$ARTIFACTS/a11y-wb-take-lock-stale.json" 20 --press "Take" >/dev/null 2>&1 || stale_code=$?
    snapshot_state "$CSTATE" "$ARTIFACTS/wb-take-lock-stale-after.json"
    wb_a11y_dump "$ARTIFACTS/a11y-wb-take-lock-retired.json" 20 ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "a11y bus dead or owned shell tree gone; retired UI cannot be qualified"
    take_lock_retired_seq="$WB_DUMP_SEQ"
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" stale-press \
        --exit-code "$stale_code" \
        --before "$ARTIFACTS/wb-take-lock-stale-before.json" \
        --after "$ARTIFACTS/wb-take-lock-stale-after.json" \
        --action Take \
        --dump "$ARTIFACTS/a11y-wb-take-lock-retired.json" \
        --title "Time for an Eyesight Break" \
        --gate-start "$WB_START" \
        --expect-pid "$WB_SHELL_PID" \
        --expect-start "$WB_SHELL_START" \
        --stamp "$ARTIFACTS/a11y-wb-take-lock-retired.json.stamp" \
        --expect-gate G-WELLBEING-ACTION-TAKE-LOCK \
        --expect-nonce "$WB_NONCE" \
        --expect-seq "$take_lock_retired_seq" ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "a stale Take press fired"
    sleep 1
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1 ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not lift the curtain"
    sleep 1
    xdotool type --delay 30 "$UNLOCK_PASSWORD" ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not type the password"
    xdotool key Return || fail G-WELLBEING-ACTION-TAKE-LOCK "could not submit"
    cstate '(.locked | not)' "unlocked" 15 ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "the password did not unlock"
    wb_break_cleanup
    tuna_gsettings_set org.gnome.desktop.notifications show-banners false ||
        fail G-WELLBEING-ACTION-TAKE-LOCK "could not restore DND"
    wb_provenance_finish
    pass G-WELLBEING-ACTION-TAKE-LOCK "an actual Take press locks the session (state-only locked evidence) and a stale Take fails"
fi

# Take-with-fade: an ACTUAL Take press (lock off, fade on) produces a
# faded frame at brightness 0.6 on the owned probe.
wb_gate_begin G-WELLBEING-ACTION-TAKE-FADE
wb_probe_ensure
tuna_gsettings_set org.gnome.desktop.notifications show-banners true ||
    fail G-WELLBEING-ACTION-TAKE-FADE "could not show banners"
cstate '(.overview_open | not)' "no overview" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "the overview is open"
cstate '.motion_policy == "full"' "full motion" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "motion is not full"
cstate '.wellbeing_effects.desaturation == 0 and .wellbeing_effects.brightness == 1' "neutral" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "effects are not neutral at gate start"
# Freeze brackets the baseline only: bracketed captures require identical
# typed manual-clock samples, while the live break countdown and fade run
# on real time below.
anim_clock 0
cstate '.animation_clock_manual' "frozen clock" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "the clock file did not freeze animation time"
wb_capture take-fade-baseline
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" owned-interior \
    --image "$ARTIFACTS/wb-take-fade-baseline.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --rgb 143,63,208 \
    --cstate-before "$ARTIFACTS/wb-take-fade-baseline-cstate-before.json" \
    --cstate-after "$ARTIFACTS/wb-take-fade-baseline-cstate-after.json" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-take-fade-baseline-check.json" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "baseline is not the live owned probe interior (overlap?)"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '.animation_clock_manual | not' "real clock" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "real time did not resume after the baseline"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight interval-seconds 10 ||
    fail G-WELLBEING-ACTION-TAKE-FADE "could not set the break interval"
# The break must outlive settle + capture + stale check so the settled
# 0.6 fade the gate asserts cannot end mid-observation (setup, not tolerance).
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight duration-seconds 60 ||
    fail G-WELLBEING-ACTION-TAKE-FADE "could not set the break duration"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight countdown false ||
    fail G-WELLBEING-ACTION-TAKE-FADE "could not silence the countdown OSD"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight fade-screen true ||
    fail G-WELLBEING-ACTION-TAKE-FADE "could not set fade-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight lock-screen false ||
    fail G-WELLBEING-ACTION-TAKE-FADE "could not clear lock-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders selected-breaks "['eyesight']" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "could not select the eyesight break"
wb_press_banner G-WELLBEING-ACTION-TAKE-FADE "$ARTIFACTS/a11y-wb-take-fade-due.json" \
    "Time for an Eyesight Break" Take 25 ||
    fail G-WELLBEING-ACTION-TAKE-FADE "no due banner to take"
cstate '.wellbeing_effects.brightness < 1' "fade started" 10 ||
    fail G-WELLBEING-ACTION-TAKE-FADE "Take produced no fade"
# The compositor stores effects as f32: settled brightness serializes as
# 0.6000000238418579, which exact f64 equality can never match. Compare
# within 1e-6 of the unchanged 0.6 target instead, and require the ramp
# to have finished so a still-running pass near target cannot qualify.
cstate '(.wellbeing_effects.animating == false) and ((.wellbeing_effects.brightness - 0.6 | if . < 0 then -. else . end) < 0.000001)' "fade settled" 10 ||
    fail G-WELLBEING-ACTION-TAKE-FADE "the fade did not settle at 0.6"
# Re-freeze the settled fade for its bracketed capture: progress already
# reached 1, so freezing holds 0.6 instead of stalling a live ramp.
anim_clock 0
cstate '.animation_clock_manual' "frozen clock" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "the clock file did not freeze animation time"
wb_capture take-fade-settled
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" fade-sample \
    "$ARTIFACTS/wb-take-fade-settled-cstate-after.json" --expect faded ||
    fail G-WELLBEING-ACTION-TAKE-FADE "faded sample not observed in state"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" verify \
    --baseline "$ARTIFACTS/wb-take-fade-baseline.png" \
    --current "$ARTIFACTS/wb-take-fade-settled.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --desaturation 0 --brightness 0.6 \
    --cstate-before "$ARTIFACTS/wb-take-fade-settled-cstate-before.json" \
    --cstate-after "$ARTIFACTS/wb-take-fade-settled-cstate-after.json" \
    --owner "$ARTIFACTS/wb-probe-owner.json" \
    --gate-start "$WB_START" \
    --receipt "$ARTIFACTS/wb-take-fade-check.json" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "no faded frame on the owned probe"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '.animation_clock_manual | not' "real clock" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "real time did not resume after the settled capture"
snapshot_state "$CSTATE" "$ARTIFACTS/wb-take-fade-stale-before.json"
stale_code=0
wb_a11y_dump "$ARTIFACTS/a11y-wb-take-fade-stale.json" 20 --press "Take" >/dev/null 2>&1 || stale_code=$?
snapshot_state "$CSTATE" "$ARTIFACTS/wb-take-fade-stale-after.json"
wb_a11y_dump "$ARTIFACTS/a11y-wb-take-fade-retired.json" 20 ||
    fail G-WELLBEING-ACTION-TAKE-FADE "a11y bus dead or owned shell tree gone; retired UI cannot be qualified"
take_fade_retired_seq="$WB_DUMP_SEQ"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" stale-press \
    --exit-code "$stale_code" \
    --before "$ARTIFACTS/wb-take-fade-stale-before.json" \
    --after "$ARTIFACTS/wb-take-fade-stale-after.json" \
    --action Take \
    --dump "$ARTIFACTS/a11y-wb-take-fade-retired.json" \
    --title "Time for an Eyesight Break" \
    --gate-start "$WB_START" \
    --expect-pid "$WB_SHELL_PID" \
    --expect-start "$WB_SHELL_START" \
    --stamp "$ARTIFACTS/a11y-wb-take-fade-retired.json.stamp" \
    --expect-gate G-WELLBEING-ACTION-TAKE-FADE \
    --expect-nonce "$WB_NONCE" \
    --expect-seq "$take_fade_retired_seq" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "a stale Take press fired"
wb_break_cleanup
tuna_gsettings_set org.gnome.desktop.notifications show-banners false ||
    fail G-WELLBEING-ACTION-TAKE-FADE "could not restore DND"
cstate '.wellbeing_effects.brightness == 1' "neutral" ||
    fail G-WELLBEING-ACTION-TAKE-FADE "the fade outlived cleanup"
wb_provenance_finish
pass G-WELLBEING-ACTION-TAKE-FADE "an actual Take press fades a frame to brightness 0.6 and a stale Take fails"

# Delay: an ACTUAL Delay press moves the live due by delay-seconds (30s),
# observed as the next due banner's arrival time.
wb_gate_begin G-WELLBEING-ACTION-DELAY
wb_probe_ensure
tuna_gsettings_set org.gnome.desktop.notifications show-banners true ||
    fail G-WELLBEING-ACTION-DELAY "could not show banners"
cstate '(.overview_open | not)' "no overview" ||
    fail G-WELLBEING-ACTION-DELAY "the overview is open"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight interval-seconds 10 ||
    fail G-WELLBEING-ACTION-DELAY "could not set the break interval"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight duration-seconds 10 ||
    fail G-WELLBEING-ACTION-DELAY "could not set the break duration"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight delay-seconds 30 ||
    fail G-WELLBEING-ACTION-DELAY "could not set delay-seconds"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight countdown false ||
    fail G-WELLBEING-ACTION-DELAY "could not silence the countdown OSD"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight fade-screen false ||
    fail G-WELLBEING-ACTION-DELAY "could not clear fade-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight lock-screen false ||
    fail G-WELLBEING-ACTION-DELAY "could not clear lock-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders selected-breaks "['eyesight']" ||
    fail G-WELLBEING-ACTION-DELAY "could not select the eyesight break"
wb_press_banner G-WELLBEING-ACTION-DELAY "$ARTIFACTS/a11y-wb-delay-due.json" \
    "Time for an Eyesight Break" Delay 25 ||
    fail G-WELLBEING-ACTION-DELAY "no due banner to delay"
delay_due_epoch="$WB_PRESS_EPOCH"
snapshot_state "$CSTATE" "$ARTIFACTS/wb-delay-stale-before.json"
stale_code=0
wb_a11y_dump "$ARTIFACTS/a11y-wb-delay-stale.json" 20 --press "Delay" >/dev/null 2>&1 || stale_code=$?
snapshot_state "$CSTATE" "$ARTIFACTS/wb-delay-stale-after.json"
# The retired dump is taken now (the redue banner is not showing yet);
# the stale verdict waits for the redue so the due schedule the live
# press set is proven undisturbed by the stale press.
wb_a11y_dump "$ARTIFACTS/a11y-wb-delay-retired.json" 20 ||
    fail G-WELLBEING-ACTION-DELAY "a11y bus dead or owned shell tree gone; retired UI cannot be qualified"
delay_retired_seq="$WB_DUMP_SEQ"
DELAYREDUE=""
end=$(($(date +%s) + 45))
while [ "$(date +%s)" -le "$end" ]; do
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2)) ||
        fail G-WELLBEING-ACTION-DELAY "keep-alive failed"
    sleep 1
    xdotool mousemove --window "$WID" $((WIDTH / 3 + 40)) $((HEIGHT / 2)) ||
        fail G-WELLBEING-ACTION-DELAY "keep-alive failed"
    sleep 1
    wb_a11y_dump "$ARTIFACTS/a11y-wb-delay-redue.json" 20 >/dev/null 2>&1 || continue
    if showing "$ARTIFACTS/a11y-wb-delay-redue.json" "Time for an Eyesight Break"; then
        delay_redue_epoch="$(date +%s)"
        DELAYREDUE=1
        break
    fi
done
[ -n "$DELAYREDUE" ] || fail G-WELLBEING-ACTION-DELAY "no redue banner after Delay"
wb_capture_after_live_action delay-redue
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" delay \
    --old-due "$delay_due_epoch" --new-due "$delay_redue_epoch" --delay-secs 30 ||
    fail G-WELLBEING-ACTION-DELAY "live due did not move by delay-seconds"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" stale-press \
    --exit-code "$stale_code" \
    --before "$ARTIFACTS/wb-delay-stale-before.json" \
    --after "$ARTIFACTS/wb-delay-stale-after.json" \
    --action Delay \
    --dump "$ARTIFACTS/a11y-wb-delay-retired.json" \
    --title "Time for an Eyesight Break" \
    --gate-start "$WB_START" \
    --expect-pid "$WB_SHELL_PID" \
    --expect-start "$WB_SHELL_START" \
    --stamp "$ARTIFACTS/a11y-wb-delay-retired.json.stamp" \
    --expect-gate G-WELLBEING-ACTION-DELAY \
    --expect-nonce "$WB_NONCE" \
    --expect-seq "$delay_retired_seq" \
    --due-kind delay --due-old "$delay_due_epoch" --due-new "$delay_redue_epoch" --due-expect 30 ||
    fail G-WELLBEING-ACTION-DELAY "a stale Delay press fired"
wb_break_cleanup
tuna_gsettings_set org.gnome.desktop.notifications show-banners false ||
    fail G-WELLBEING-ACTION-DELAY "could not restore DND"
wb_provenance_finish
pass G-WELLBEING-ACTION-DELAY "an actual Delay press moves the live due by delay-seconds and a stale Delay fails"

# Skip: GNOME 51 offers Skip ONLY on the upcoming notice (breakManager.js
# at 2177bdf9, lines 985-1023); the due notice carries Delay+Take with no
# Skip (lines 1133-1162). An ACTUAL Skip press on the upcoming warning
# retires it and leaves the due schedule undisturbed (the press is a
# timer no-op), observed as the due banner still arriving on the
# original schedule. A stale Skip press must fail.
wb_gate_begin G-WELLBEING-ACTION-SKIP
wb_probe_ensure
tuna_gsettings_set org.gnome.desktop.notifications show-banners true ||
    fail G-WELLBEING-ACTION-SKIP "could not show banners"
cstate '(.overview_open | not)' "no overview" ||
    fail G-WELLBEING-ACTION-SKIP "the overview is open"
# Interval 130: with remaining 130 at enable, the one-shot upcoming warning
# posts ~10 s into the poll (first 2 s tick with remaining <= 120), mid-poll
# with warm dumps. At 65 it posts on the select-breaks tick itself and its
# 4 s fuse expires before the first dumps can see it (run 38467423094).
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight interval-seconds 130 ||
    fail G-WELLBEING-ACTION-SKIP "could not set the break interval"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight duration-seconds 10 ||
    fail G-WELLBEING-ACTION-SKIP "could not set the break duration"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight delay-seconds 30 ||
    fail G-WELLBEING-ACTION-SKIP "could not set delay-seconds"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight notify-upcoming true ||
    fail G-WELLBEING-ACTION-SKIP "could not enable upcoming notices"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight countdown false ||
    fail G-WELLBEING-ACTION-SKIP "could not silence the countdown OSD"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight fade-screen false ||
    fail G-WELLBEING-ACTION-SKIP "could not clear fade-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders.eyesight lock-screen false ||
    fail G-WELLBEING-ACTION-SKIP "could not clear lock-screen"
tuna_gsettings_set org.gnome.desktop.break-reminders selected-breaks "['eyesight']" ||
    fail G-WELLBEING-ACTION-SKIP "could not select the eyesight break"
skip_enable_epoch="$(date +%s)"
skip_orig_due_epoch=$((skip_enable_epoch + 130))
wb_press_banner G-WELLBEING-ACTION-SKIP "$ARTIFACTS/a11y-wb-skip-upcoming.json" \
    "Eyesight Break Soon" Skip 30 ||
    fail G-WELLBEING-ACTION-SKIP "no upcoming banner to skip"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" notice-buttons \
    "$ARTIFACTS/a11y-wb-skip-upcoming.json" --title "Eyesight Break Soon" \
    --expect Delay,Skip --reject Take ||
    fail G-WELLBEING-ACTION-SKIP "the upcoming banner does not offer Delay+Skip without Take"
snapshot_state "$CSTATE" "$ARTIFACTS/wb-skip-stale-before.json"
stale_code=0
wb_a11y_dump "$ARTIFACTS/a11y-wb-skip-stale.json" 20 --press "Skip" >/dev/null 2>&1 || stale_code=$?
snapshot_state "$CSTATE" "$ARTIFACTS/wb-skip-stale-after.json"
# The retired dump is taken now (the due banner is not showing yet);
# the stale verdict waits for the due so the original schedule the
# live press left undisturbed is proven intact after the stale press.
wb_a11y_dump "$ARTIFACTS/a11y-wb-skip-retired.json" 20 ||
    fail G-WELLBEING-ACTION-SKIP "a11y bus dead or owned shell tree gone; retired UI cannot be qualified"
skip_retired_seq="$WB_DUMP_SEQ"
# Sample at wb_press_banner's cadence: one keep-alive move per 0.5 s step
# keeps idle under GNOME's IDLE_TIME (1 s), so the due banner shows to an
# active user for the full BANNER_TIMEOUT. With 1 s gaps the banner could
# post to an "away" user and expire 2 s after the next move, and a sample
# could then land in its slide-out, when expiry has retired its actions
# and the shell is clearing the card mid-walk (title seen, action row
# already gone). A sample counts once the banner's action row is
# observable (any notice action pressable); the Take+Delay/no-Skip
# verdict below is pinned on that same sample. Arrival is the first
# sighting of the title.
SKIPDUE=""
skip_due_epoch=""
skip_step=0
end=$(($(date +%s) + 150))
while [ "$(date +%s)" -le "$end" ]; do
    xdotool mousemove --window "$WID" $((WIDTH / 3 + skip_step % 2 * 40)) $((HEIGHT / 2)) ||
        fail G-WELLBEING-ACTION-SKIP "keep-alive failed"
    skip_step=$((skip_step + 1))
    sleep 0.5
    wb_a11y_dump "$ARTIFACTS/a11y-wb-skip-due.json" 20 >/dev/null 2>&1 || continue
    showing "$ARTIFACTS/a11y-wb-skip-due.json" "Time for an Eyesight Break" || continue
    if [ -z "$skip_due_epoch" ]; then
        skip_due_epoch="$(date +%s)"
        # The banner lives BANNER_TIMEOUT (4 s) once shown.
        end=$((skip_due_epoch + 6))
    fi
    # A break banner opens collapsed; Super+N shows its actions.
    xdotool key super+n || fail G-WELLBEING-ACTION-SKIP "could not expand the due banner"
    sleep 0.3
    wb_a11y_dump "$ARTIFACTS/a11y-wb-skip-due.json" 20 >/dev/null 2>&1 || continue
    if jq -e 'any(.[]; (.name == "Take" or .name == "Delay" or .name == "Skip")
            and .role != "label" and .showing)' \
        "$ARTIFACTS/a11y-wb-skip-due.json" >/dev/null; then
        SKIPDUE=1
        break
    fi
done
[ -n "$skip_due_epoch" ] || fail G-WELLBEING-ACTION-SKIP "no due banner on the original schedule after Skip"
[ -n "$SKIPDUE" ] || fail G-WELLBEING-ACTION-SKIP "the due banner does not offer Take+Delay without Skip"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" notice-buttons \
    "$ARTIFACTS/a11y-wb-skip-due.json" --title "Time for an Eyesight Break" \
    --expect Take,Delay --reject Skip ||
    fail G-WELLBEING-ACTION-SKIP "the due banner does not offer Take+Delay without Skip"
# Capture label stays skip-redue: pinned by test_wb_shell_contract.py.
wb_capture_after_live_action skip-redue
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" skip-undisturbed \
    --orig-due "$skip_orig_due_epoch" --due-arrival "$skip_due_epoch" ||
    fail G-WELLBEING-ACTION-SKIP "the Skip press disturbed the due schedule"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" stale-press \
    --exit-code "$stale_code" \
    --before "$ARTIFACTS/wb-skip-stale-before.json" \
    --after "$ARTIFACTS/wb-skip-stale-after.json" \
    --action Skip \
    --dump "$ARTIFACTS/a11y-wb-skip-retired.json" \
    --title "Eyesight Break Soon" \
    --gate-start "$WB_START" \
    --expect-pid "$WB_SHELL_PID" \
    --expect-start "$WB_SHELL_START" \
    --stamp "$ARTIFACTS/a11y-wb-skip-retired.json.stamp" \
    --expect-gate G-WELLBEING-ACTION-SKIP \
    --expect-nonce "$WB_NONCE" \
    --expect-seq "$skip_retired_seq" \
    --due-kind skip-undisturbed --due-old "$skip_orig_due_epoch" --due-new "$skip_due_epoch" --due-expect 0 ||
    fail G-WELLBEING-ACTION-SKIP "a stale Skip press fired"
wb_break_cleanup
tuna_gsettings_set org.gnome.desktop.notifications show-banners false ||
    fail G-WELLBEING-ACTION-SKIP "could not restore DND"
wb_provenance_finish
pass G-WELLBEING-ACTION-SKIP "an actual Skip press on the upcoming notice retires it with the schedule undisturbed and a stale Skip fails"

# Negative controls: neutral frames FAIL the effect assertions (assertion
# failure, same build, not source-identity failure); intermediate RGB is
# asserted explicitly, not just endpoints; a post-cleanup stale press FAILS.
# The intermediates' brackets were proven when their ramps consumed them,
# so this gate re-verifies their pixels only. Callback-retirement stays
# explicitly unqualified at e2e (qualified at unit/GTK level elsewhere):
# no callback evidence is claimed here.
wb_gate_begin G-WELLBEING-NEGATIVE
wb_probe_ensure
gray_start="$(jq -r '.gate_start_epoch' "$ARTIFACTS/wb-G-WELLBEING-PIXEL-GRAY-provenance.json")"
if [ -z "$gray_start" ] || [ "$gray_start" = "null" ]; then
    fail G-WELLBEING-NEGATIVE "gray gate provenance missing; controls have no admitted source"
fi
for spec in "gray:1:1" "fade:0:0.6" "both:1:0.6"; do
    name="${spec%%:*}"
    rest="${spec#*:}"
    desat="${rest%%:*}"
    bright="${rest##*:}"
    [ -f "$ARTIFACTS/wb-$name-baseline.png" ] ||
        fail G-WELLBEING-NEGATIVE "missing $name baseline for the neutral control"
    "$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" negative-neutral \
        --baseline "$ARTIFACTS/wb-$name-baseline.png" \
        --neutral "$ARTIFACTS/wb-$name-baseline.png" \
        --regions "$ARTIFACTS/wb-regions.json" \
        --desaturation "$desat" --brightness "$bright" ||
        fail G-WELLBEING-NEGATIVE "neutral passed the $name assertion (weak test)"
done
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" verify \
    --baseline "$ARTIFACTS/wb-gray-baseline.png" \
    --current "$ARTIFACTS/wb-gray-ramp-1500.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --desaturation 0.75 --brightness 1 \
    --receipt "$ARTIFACTS/wb-negative-gray-mid-check.json" ||
    fail G-WELLBEING-NEGATIVE "the gray 1500ms intermediate diverged from 0.75"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-frame-proof.py" verify \
    --baseline "$ARTIFACTS/wb-fade-baseline.png" \
    --current "$ARTIFACTS/wb-fade-ramp-1500.png" \
    --regions "$ARTIFACTS/wb-regions.json" \
    --desaturation 0 --brightness 0.7 \
    --receipt "$ARTIFACTS/wb-negative-fade-mid-check.json" ||
    fail G-WELLBEING-NEGATIVE "the fade 1500ms intermediate diverged from 0.7"
snapshot_state "$CSTATE" "$ARTIFACTS/wb-negative-stale-before.json"
stale_code=0
wb_a11y_dump "$ARTIFACTS/a11y-wb-negative-stale.json" 20 --press "Take" >/dev/null 2>&1 || stale_code=$?
snapshot_state "$CSTATE" "$ARTIFACTS/wb-negative-stale-after.json"
wb_a11y_dump "$ARTIFACTS/a11y-wb-negative-retired.json" 20 ||
    fail G-WELLBEING-NEGATIVE "a11y bus dead or owned shell tree gone; retired UI cannot be qualified"
negative_retired_seq="$WB_DUMP_SEQ"
"$PY" "$ROOT/scripts/lib/tuna-wellbeing-action-proof.py" stale-press \
    --exit-code "$stale_code" \
    --before "$ARTIFACTS/wb-negative-stale-before.json" \
    --after "$ARTIFACTS/wb-negative-stale-after.json" \
    --action Take \
    --dump "$ARTIFACTS/a11y-wb-negative-retired.json" \
    --title "Time for an Eyesight Break" \
    --gate-start "$WB_START" \
    --expect-pid "$WB_SHELL_PID" \
    --expect-start "$WB_SHELL_START" \
    --stamp "$ARTIFACTS/a11y-wb-negative-retired.json.stamp" \
    --expect-gate G-WELLBEING-NEGATIVE \
    --expect-nonce "$WB_NONCE" \
    --expect-seq "$negative_retired_seq" ||
    fail G-WELLBEING-NEGATIVE "a post-cleanup stale Take press fired"
wb_capture_after_live_action negative-baseline
wb_provenance_finish
pass G-WELLBEING-NEGATIVE "neutral frames fail every effect assertion, intermediates hold, stale presses fail"

# Leave no trace for later gates: close the owned probe, restore the
# journey's DND state and real animation time.
if [ -n "$WB_PROBE_PID" ]; then
    kill "$WB_PROBE_PID" 2>/dev/null || true
    wait "$WB_PROBE_PID" 2>/dev/null || true
    WB_PROBE_PID=""
fi
cstate ".windows | length == $WB_WINDOWS_BEFORE" "probe closed" ||
    fail G-WELLBEING-NEGATIVE "the owned probe did not close"
tuna_gsettings_set org.gnome.desktop.notifications show-banners "$DND_BEFORE" ||
    fail G-WELLBEING-NEGATIVE "could not restore DND"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '(.animation_clock_manual | not)' "real clock" ||
    fail G-WELLBEING-NEGATIVE "the animation clock did not resume"
