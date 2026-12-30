#!/bin/sh
# Sourced by tuna-gtk-shell-proof, also used by its focused
# --notify-lock-only run. Requires that harness's private bus, GTK shell,
# AT-SPI, pam_wrapper unlock, libcanberra player stand-in
# ($ARTIFACTS/canberra-calls) and assertion helpers.
#
# GNOME 51's lock-screen notifications (js/ui/unlockDialog.js
# NotificationsBox) and notification sounds (js/ui/messageTray.js
# Notification.playSound), #348:
#   G-NOTIFY-LOCK        while locked no banner shows; each installed app
#                        with unseen notifications and show-in-lock-screen
#                        shows its name and count, its titles and bodies
#                        only with details-in-lock-screen; a critical one
#                        reveals nothing more; an app kept off the lock
#                        screen, or disabled, is absent from the tree
#   G-NOTIFY-LOCK-PIXELS a redacted source's pixels do not depend on its
#                        text (a replaced title and body change nothing);
#                        allowing details changes them; taking them back
#                        builds the box anew, with the critical fill it
#                        did not have, and a second round restores that
#                        frame exactly
#   G-NOTIFY-LOCK-PUSH   a list taller than the room under the clock
#                        raises the clock (UnlockDialogLayout stackY), at
#                        most to a tenth of the height from the top, and
#                        never reaches over it; it settles back after
#   G-NOTIFY-LOCK-LIVE   arrivals and the global and per-app keys reach
#                        the locked screen at once; unlocking takes the
#                        list away and the queued banners, with their
#                        sound, follow
#   G-NOTIFY-WAKE        a notification reaching the lock screen's list
#                        wakes the blanked locked screen, keeps the
#                        lightbox off past idle-delay without faking
#                        input, and sends org.gnome.ScreenSaver
#                        WakeUpScreen, unless show-banners is off; it
#                        never unlocks (unlockDialog.js _wakeUpScreenForSource)
#   G-NOTIFY-LOCK-MEDIA  an MPRIS player that can play lists above the
#                        sources with its app name, track and artists
#                        (MediaMessage); Play reaches it while locked and
#                        turns to Pause; its app's show-in-lock-screen
#                        and leaving the bus take it away
#   G-NOTIFY-CALENDAR-MEDIA the same player lists in the date menu above
#                        the notifications (MessageView._setupMpris,
#                        #1037); Play reaches it and turns to Pause; its
#                        app's enable and leaving the bus take it away
#   G-NOTIFY-SOUND       a banner plays its sound-name (else sound-file)
#                        through the event-sound player as it shows,
#                        unless enable-sound-alerts or event-sounds is off
#   G-NOTIFY-RESTORE     what a disabled app sent stays out of the date
#                        menu's list; enabling the app brings it back
#                        there at once, with no banner (messageTray.js
#                        _onSourceEnableChanged hides, never drops)
#   G-NOTIFY-EXPANDED    a banner opens collapsed (one body line, no
#                        action buttons) unless critical or its app's
#                        force-expanded is on, read as it shows; the
#                        pointer coming onto it expands and holds it
#                        (messageTray.js _expandBanner)
#   G-NOTIFY-HOVER-FOCUS that pointer also gives the banner the keyboard
#                        (messageTray.js _ensureBannerFocused), and the
#                        session's shortcuts still work
#   G-NOTIFY-LIST-EXPANDED a date-menu card opens on one body line with no
#                        actions; its expand button shows the rest and the
#                        actions, one of which reaches the sender and takes
#                        the card away (messageList.js Message.expand)
#   G-NOTIFY-LIST-ACTIVATE a pointer click on a date-menu card runs its
#                        default action and takes it away, a click on its
#                        expand button does not; what was acted on from
#                        its banner is not listed (messageTray.js activate)

NL_SCHEMA=org.gnome.desktop.notifications
NL_APP_SCHEMA=org.gnome.desktop.notifications.application
NL_APPS="tuna-lock-private tuna-lock-detailed tuna-lock-hidden tuna-lock-off tuna-lock-push tuna-sound-on tuna-sound-muted tuna-expand-plain tuna-expand-forced"

nl_app() { printf '%s:/org/gnome/desktop/notifications/application/%s/' "$NL_APP_SCHEMA" "$1"; }

# Notify as installed app $1: summary $2, body $3, urgency byte $4, more
# hints $5, replacing $6, actions $7. Prints the id.
nl_notify() {
    nl_out=$(gdbus call --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify \
        -- "Tuna Lock Proof" "${6:-0}" "" "$2" "$3" "${7:-[]}" \
        "{'desktop-entry': <'$1'>, 'urgency': <byte $4>${5:+, $5}}" -1) || return 1
    printf '%s %s\n' "$1" "$nl_out" >>"$ARTIFACTS/notify-lock.log"
    printf '%s\n' "$nl_out" | sed -n 's/.*uint32 \([0-9][0-9]*\).*/\1/p'
}

nl_close() {
    gdbus call --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.CloseNotification "$1" >/dev/null 2>&1 || true
}

# Dump the shell's accessible tree as a11y-notify-$1.json.
nl_dump() {
    nl_tree="$ARTIFACTS/a11y-notify-$1.json"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$nl_tree" 20 ||
        fail "$2" "accessibility dump failed ($1)"
}

# Any node, showing or not, whose name or description holds $2.
nl_mentions() {
    jq -e --arg s "$2" 'any(.[]; ((.name // "") + " " + (.description // "")) | contains($s))' "$1" >/dev/null
}

# Dump until jq filter $2 holds (the shell redraws on its main loop).
nl_until() {
    nl_end=$(($(date +%s) + 10))
    while :; do
        nl_dump "$1" "$3"
        jq -e "$2" "$nl_tree" >/dev/null && return 0
        [ "$(date +%s)" -lt "$nl_end" ] || return 1
        sleep 0.5
    done
}

# How many notification sounds the player was asked for.
nl_sounds() {
    if [ -f "$ARTIFACTS/canberra-calls" ]; then
        grep -c -- '--description Notification sound' "$ARTIFACTS/canberra-calls" || true
    else
        echo 0
    fi
}

# The bottom of the screen from row $3 down: 0 when $1 and $2 match
# there pixel for pixel, 1 when they differ.
nl_band_same() {
    "$PY" - "$1" "$2" "$3" <<'NL_BAND'
import sys
from PIL import Image, ImageChops
a = Image.open(sys.argv[1]).convert("RGB")
b = Image.open(sys.argv[2]).convert("RGB")
top = int(sys.argv[3])
box = (0, top, a.size[0], a.size[1])
diff = ImageChops.difference(a.crop(box), b.crop(box)).getbbox()
print("same" if diff is None else f"differs in {diff}")
sys.exit(0 if diff is None else 1)
NL_BAND
}

nl_shot() {
    sleep 1
    scrot "$ARTIFACTS/notify-lock-$1.png" >/dev/null
}

# nl_click STEP "X Y": click the window point, the pointer moved there first
# so the press does not arrive with the motion. CI's click on the drawn
# Expand button dismissed the date menu (#2840), so record the point, the
# pointer and what follows; the compositor logs what the press met
# (TUNA_POINTER_TRACE).
nl_click() {
    xdotool mousemove --window "$WID" "${2% *}" "${2#* }"
    sleep 0.5
    {
        echo "window point $2"
        xdotool getmouselocation
    } >"$ARTIFACTS/notify-lock-$1-pointer.txt"
    xdotool click 1
    sleep 0.5
    scrot -o "$ARTIFACTS/notify-lock-$1-after.png" >/dev/null
    nl_dump "$1-after" G-NOTIFY-LIST-ACTIVATE
}
# nl_card_point STEP TITLE [BUTTON]: "X Y" on screen of the title, or the
# button named BUTTON, of the date menu's card TITLE. GTK reports a
# popover's bounds in its own frame, so the card is found on screen by its
# fill (style.css .message): the first row with a run of it as wide as the
# card is the card's top edge. The title is placed from there by its reported
# offset. That offset is off by the paddings GTK leaves out, which is more
# than the round expand button's radius, so that button (BUTTON "Expand") is
# found by its own fill in the header: the second round button from the right.
nl_card_point() {
    # stdout is the point alone: the dump's node count on it moved the click
    # off the menu (#2840).
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notify-$1.json" 20 >&2 || return 1
    scrot -o "$ARTIFACTS/notify-lock-$1.png" >/dev/null || return 1
    "$PY" - "$ARTIFACTS/notify-lock-$1.png" "$ARTIFACTS/a11y-notify-$1.json" "$2" "${3:-}" <<'PY'
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("RGB")
title, button = sys.argv[3:5]
nodes = [n for n in json.load(open(sys.argv[2])) if n.get("showing") and n.get("bounds") and n["bounds"][2] > 0]
cards = [n["bounds"] for n in nodes if n["role"] == "alert" and n["name"] == title]
wanted = ("push button", "button") if button else ("label",)
targets = [n["bounds"] for n in nodes if n["role"] in wanted and n["name"] == (button or title)]
if len(cards) != 1 or len(targets) != 1:
    sys.exit(f"{len(cards)} cards named {title!r}, {len(targets)} targets in it")
(cx, cy, cw, _), (tx, ty, tw, th) = cards[0], targets[0]
px, (width, height) = image.load(), image.size
fill = lambda p: all(abs(a - b) <= 3 for a, b in zip(p, (0x54, 0x54, 0x5A)))
def header_button(left, top):
    # White at 15% over the card (style.css .message-expand-button). Only
    # runs of 10px count: text has no flat runs of this colour.
    chip = lambda p: all(abs(a - b) <= 4 for a, b in zip(p, (0x6E, 0x6E, 0x73)))
    buttons = []  # [x0, x1, y0, y1]
    for y in range(top, min(top + 48, height)):
        start = None
        for x in range(max(left, 0), min(left + cw, width) + 1):
            if x < min(left + cw, width) and chip(px[x, y]):
                start = x if start is None else start
                continue
            if start is not None and x - start >= 10:
                for b in buttons:
                    if start <= b[1] and x - 1 >= b[0]:
                        b[:] = [min(b[0], start), max(b[1], x - 1), b[2], y]
                        break
                else:
                    buttons.append([start, x - 1, y, y])
            start = None
    if len(buttons) != 2:
        sys.exit(f"{len(buttons)} round buttons in the card's header, not two")
    x0, x1, y0, y1 = min(buttons)
    print((x0 + x1) // 2, (y0 + y1) // 2)
for y in range(32, height):
    start = None
    for x in range(width + 1):
        if x < width and fill(px[x, y]):
            start = x if start is None else start
            continue
        # The corners round the top row off by their radius at most.
        if start is not None and cw - 40 <= x - start <= cw + 2:
            left = (start + x) / 2 - cw / 2
            if button:
                header_button(round(left), y)
            else:
                print(round(left + tx - cx + tw / 2), round(y + ty - cy + th / 2))
            sys.exit()
        start = None
sys.exit(f"no {cw} px wide card on screen")
PY
}

notify_lock_proof() {
    nl_desktop_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    mkdir -p "$nl_desktop_dir"
    for nl_id in $NL_APPS; do
        nl_name=$(printf '%s' "$nl_id" | sed 's/^tuna-/Tuna /; s/-/ /g; s/\b\(.\)/\u\1/g')
        printf '[Desktop Entry]\nName=%s\nExec=true\nType=Application\n' "$nl_name" \
            >"$nl_desktop_dir/$nl_id.desktop"
    done
    nl_children_before=$(gsettings get "$NL_SCHEMA" application-children)
    nl_banners_before=$(gsettings get "$NL_SCHEMA" show-banners)
    nl_event_sounds_before=$(gsettings get org.gnome.desktop.sound event-sounds)
    tuna_gsettings_set "$NL_SCHEMA" show-banners true
    tuna_gsettings_set "$NL_SCHEMA" show-in-lock-screen true
    tuna_gsettings_set org.gnome.desktop.sound event-sounds true
    tuna_gsettings_set "$(nl_app tuna-lock-detailed)" details-in-lock-screen true
    tuna_gsettings_set "$(nl_app tuna-lock-hidden)" show-in-lock-screen false
    tuna_gsettings_set "$(nl_app tuna-lock-off)" enable false
    tuna_gsettings_set "$(nl_app tuna-sound-muted)" enable-sound-alerts false
    sleep 1
    nl_ids=""

    # Lock, then notify: nothing is seen, so everything waits for the
    # lock screen and, after it, the banners.
    xdotool key super+l
    cstate '.locked' "locked for notifications" 10 || fail G-NOTIFY-LOCK "Super+L did not lock"
    sleep 2
    xdotool mousemove --window "$WID" 40 80
    nl_sounds_locked=$(nl_sounds)
    nl_private=$(nl_notify tuna-lock-private "Private Summary" "PRIVATE-BODY-ONE secret" 1) ||
        fail G-NOTIFY-LOCK "Notify failed"
    nl_critical=$(nl_notify tuna-lock-private "Private Critical" "PRIVATE-BODY-TWO secret" 2 \
        "'sound-name': <'message-new-instant'>") || fail G-NOTIFY-LOCK "Notify failed"
    nl_detailed=$(nl_notify tuna-lock-detailed "Detailed Summary" "Detailed body text" 1) ||
        fail G-NOTIFY-LOCK "Notify failed"
    nl_hidden=$(nl_notify tuna-lock-hidden "Hidden Summary" "HIDDEN-BODY" 2) ||
        fail G-NOTIFY-LOCK "Notify failed"
    nl_off=$(nl_notify tuna-lock-off "Off Summary" "OFF-BODY" 2) || fail G-NOTIFY-LOCK "Notify failed"
    nl_ids="$nl_private $nl_critical $nl_detailed $nl_hidden $nl_off"
    nl_until locked '[.[] | select(.showing)] | (any(.name == "Tuna Lock Private") and any(.name == "Detailed Summary Detailed body text"))' G-NOTIFY-LOCK ||
        fail G-NOTIFY-LOCK "the lock screen does not list the two allowed sources"
    nl_locked="$nl_tree"
    showing "$nl_locked" "Tuna Lock Detailed" || fail G-NOTIFY-LOCK "the detailed source is not named"
    # Two unseen, one of them critical: a count, nothing more.
    showing "$nl_locked" "2" || fail G-NOTIFY-LOCK "the redacted source does not count its two notifications"
    # GNOME's 433px box, less its padding and icon (docs/parity/P-NT-03.md).
    jq -e 'any(.[]; .showing and .name == "Detailed Summary Detailed body text" and .bounds[2] == 369)' \
        "$nl_locked" >/dev/null || fail G-NOTIFY-LOCK "a source box is not as wide as GNOME's"
    # No title or body of a redacted, hidden or disabled source anywhere
    # in the tree, shown or not.
    for nl_secret in "Private Summary" "Private Critical" "PRIVATE-BODY" \
        "Hidden Summary" "HIDDEN-BODY" "Off Summary" "OFF-BODY"; do
        if nl_mentions "$nl_locked" "$nl_secret"; then
            fail G-NOTIFY-LOCK "the locked shell's accessible tree holds \"$nl_secret\""
        fi
    done
    # App names also label the (unshown) app grid: only what shows counts.
    for nl_secret in "Tuna Lock Hidden" "Tuna Lock Off"; do
        if showing "$nl_locked" "$nl_secret"; then
            fail G-NOTIFY-LOCK "\"$nl_secret\" shows on the lock screen"
        fi
    done
    [ "$(nl_sounds)" = "$nl_sounds_locked" ] ||
        fail G-NOTIFY-LOCK "a notification sound played while locked (no banner shows there)"
    cstate '.locked' "still locked with notifications" 2 || fail G-NOTIFY-LOCK "a notification unlocked the session"
    pass G-NOTIFY-LOCK "locked: no banner or sound; allowed apps show name and count, details only with details-in-lock-screen, critical reveals nothing; show-in-lock-screen off and disabled apps are absent from the tree"

    # Pixels: below the clock, the redacted source draws the same frame
    # whatever its text says.
    nl_top=$(jq -r '[.[] | select(.showing and .name == "Click or press a key" and .bounds != null) | .bounds[1] + .bounds[3]][0] // empty' "$nl_locked")
    [ -n "$nl_top" ] || nl_top=$((HEIGHT * 2 / 3 + 10))
    nl_shot redacted
    nl_replaced=$(nl_notify tuna-lock-private "Replaced With A Much Longer Title" \
        "WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW MMMMMMMMMMMMMMMMMMMMMMMMMM" 2 \
        "'sound-name': <'message-new-instant'>" "$nl_critical") || fail G-NOTIFY-LOCK-PIXELS "Notify failed"
    [ "$nl_replaced" = "$nl_critical" ] || fail G-NOTIFY-LOCK-PIXELS "the replacement got a new id"
    nl_until replaced 'any(.[]; .showing and .name == "Tuna Lock Private")' G-NOTIFY-LOCK-PIXELS ||
        fail G-NOTIFY-LOCK-PIXELS "the redacted source left after a replacement"
    nl_mentions "$nl_tree" "Much Longer" && fail G-NOTIFY-LOCK-PIXELS "the replaced title reached the tree"
    nl_shot replaced
    nl_band_same "$ARTIFACTS/notify-lock-redacted.png" "$ARTIFACTS/notify-lock-replaced.png" "$nl_top" ||
        fail G-NOTIFY-LOCK-PIXELS "the redacted source's pixels changed with its text"
    tuna_gsettings_set "$(nl_app tuna-lock-private)" details-in-lock-screen true
    nl_until detailed 'any(.[]; .showing and .name == "Replaced With A Much Longer Title WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW MMMMMMMMMMMMMMMMMMMMMMMMMM")' G-NOTIFY-LOCK-PIXELS ||
        fail G-NOTIFY-LOCK-PIXELS "details-in-lock-screen on did not show the details at once"
    nl_shot detailed
    if nl_band_same "$ARTIFACTS/notify-lock-replaced.png" "$ARTIFACTS/notify-lock-detailed.png" "$nl_top"; then
        fail G-NOTIFY-LOCK-PIXELS "allowing details did not change the lock screen's pixels"
    fi
    tuna_gsettings_set "$(nl_app tuna-lock-private)" details-in-lock-screen false
    nl_until redacted-again '(any(.[]; .showing and .name == "Tuna Lock Private")) and (any(.[]; (.name // "") | contains("Much Longer")) | not)' G-NOTIFY-LOCK-PIXELS ||
        fail G-NOTIFY-LOCK-PIXELS "details-in-lock-screen off did not take the details back"
    nl_shot redacted-again
    # As GNOME, a redacted box built before its critical notification
    # keeps the faint fill; taking details back builds it anew.
    if nl_band_same "$ARTIFACTS/notify-lock-replaced.png" "$ARTIFACTS/notify-lock-redacted-again.png" "$nl_top"; then
        fail G-NOTIFY-LOCK-PIXELS "a rebuilt redacted box did not take the critical fill"
    fi
    tuna_gsettings_set "$(nl_app tuna-lock-private)" details-in-lock-screen true
    nl_until detailed-again 'any(.[]; .showing and (.name // "" | contains("Much Longer")))' G-NOTIFY-LOCK-PIXELS ||
        fail G-NOTIFY-LOCK-PIXELS "details-in-lock-screen on did not show the details again"
    tuna_gsettings_set "$(nl_app tuna-lock-private)" details-in-lock-screen false
    nl_until redacted-third '(any(.[]; .showing and .name == "Tuna Lock Private")) and (any(.[]; (.name // "") | contains("Much Longer")) | not)' G-NOTIFY-LOCK-PIXELS ||
        fail G-NOTIFY-LOCK-PIXELS "details-in-lock-screen off did not take the details back again"
    nl_shot redacted-third
    nl_band_same "$ARTIFACTS/notify-lock-redacted-again.png" "$ARTIFACTS/notify-lock-redacted-third.png" "$nl_top" ||
        fail G-NOTIFY-LOCK-PIXELS "taking details back did not restore the redacted frame"
    pass G-NOTIFY-LOCK-PIXELS "a redacted source's pixels are the same whatever its text; details change them and taking them back restores the rebuilt box's frame exactly"

    # A list taller than the room under the clock raises the clock, up to
    # a tenth of the height from the top; only the rest scrolls.
    nl_hint() { # tree, jq field expression on the hint's bounds
        jq -r "[.[] | select(.showing and .name == \"Click or press a key\" and .bounds != null) | .bounds | $2][0] // empty" "$1"
    }
    nl_dump push-before G-NOTIFY-LOCK-PUSH
    nl_hint0=$(nl_hint "$nl_tree" '.[1]')
    [ -n "$nl_hint0" ] || fail G-NOTIFY-LOCK-PUSH "no clock hint on the lock screen"
    nl_shot push-before
    tuna_gsettings_set "$(nl_app tuna-lock-push)" details-in-lock-screen true
    for nl_n in $(seq 1 16); do
        nl_notify tuna-lock-push "Push Note $nl_n" "Push body $nl_n" 1 >/dev/null ||
            fail G-NOTIFY-LOCK-PUSH "Notify failed"
    done
    nl_until push-after "[.[] | select(.showing and .name == \"Click or press a key\" and .bounds != null) | .bounds[1]][0] < $nl_hint0 - 20" G-NOTIFY-LOCK-PUSH ||
        fail G-NOTIFY-LOCK-PUSH "a list taller than the room under the clock did not raise it"
    sleep 1
    nl_dump push-after G-NOTIFY-LOCK-PUSH
    nl_hint1=$(nl_hint "$nl_tree" '.[1]')
    nl_hint_bottom=$(nl_hint "$nl_tree" '.[1] + .[3]')
    # GNOME's stack stops a tenth of the height from the top: 125 rows
    # down at 800, so it rises 45 at most.
    [ $((nl_hint0 - nl_hint1)) -le $((HEIGHT / 2 - 275 - HEIGHT / 10 + 1)) ] ||
        fail G-NOTIFY-LOCK-PUSH "the clock rose $((nl_hint0 - nl_hint1)) px, past a tenth of the height from the top"
    nl_list_top=$(jq -r '[.[] | select(.showing and (.name == "Tuna Lock Push" or .name == "Tuna Lock Detailed" or .name == "Tuna Lock Private") and .bounds != null) | .bounds[1]] | min // empty' "$nl_tree")
    [ -n "$nl_list_top" ] || fail G-NOTIFY-LOCK-PUSH "the sources are not on the lock screen"
    [ "$nl_list_top" -ge "$nl_hint_bottom" ] ||
        fail G-NOTIFY-LOCK-PUSH "the list (top $nl_list_top) reaches over the clock (bottom $nl_hint_bottom)"
    nl_shot push-after
    # Off the lock screen, the clock goes back down.
    tuna_gsettings_set "$(nl_app tuna-lock-push)" show-in-lock-screen false
    nl_until push-back "[.[] | select(.showing and .name == \"Click or press a key\" and .bounds != null) | .bounds[1]][0] == $nl_hint0" G-NOTIFY-LOCK-PUSH ||
        fail G-NOTIFY-LOCK-PUSH "the clock did not come back down with the list"
    pass G-NOTIFY-LOCK-PUSH "a list taller than the room under the clock raises it, at most to a tenth of the height from the top, never overlapping it; it settles back when the list shrinks"

    # Live: a new arrival, the global switch.
    nl_second=$(nl_notify tuna-lock-detailed "Detailed Second" "Second body" 1) ||
        fail G-NOTIFY-LOCK-LIVE "Notify failed"
    nl_ids="$nl_ids $nl_second"
    nl_until arrival 'any(.[]; .showing and .name == "Detailed Second Second body")' G-NOTIFY-LOCK-LIVE ||
        fail G-NOTIFY-LOCK-LIVE "a notification arriving while locked did not reach the lock screen"
    tuna_gsettings_set "$NL_SCHEMA" show-in-lock-screen false
    nl_until global-off '(any(.[]; .showing and ((.name // "") | startswith("Tuna Lock") or startswith("Detailed")))) | not' G-NOTIFY-LOCK-LIVE ||
        fail G-NOTIFY-LOCK-LIVE "the global show-in-lock-screen off left sources on the lock screen"
    tuna_gsettings_set "$NL_SCHEMA" show-in-lock-screen true
    nl_until global-on 'any(.[]; .showing and .name == "Tuna Lock Private")' G-NOTIFY-LOCK-LIVE ||
        fail G-NOTIFY-LOCK-LIVE "the global show-in-lock-screen on did not bring the sources back"
    [ "$(nl_sounds)" = "$nl_sounds_locked" ] ||
        fail G-NOTIFY-LOCK-LIVE "a notification sound played while locked"

    # Wake: let the locked screen blank, then notify without input.
    nl_idle_before=$(gsettings get org.gnome.desktop.session idle-delay)
    nl_animations_before=$(gsettings get org.gnome.desktop.interface enable-animations)
    tuna_gsettings_set org.gnome.desktop.interface enable-animations true
    gdbus monitor --session --dest org.gnome.ScreenSaver >"$ARTIFACTS/notify-wake-dbus.log" 2>&1 &
    nl_monitor=$!
    tuna_gsettings_set org.gnome.desktop.session idle-delay 3
    # Earlier arrivals woke the screen (WakeUpScreen), and only real input
    # lets it idle-blank again: move the pointer, off where it is.
    xdotool mousemove --window "$WID" 60 100
    cstate '.locked and .idle_blank_alpha == 1' "locked screen blanked" 30 ||
        fail G-NOTIFY-WAKE "the locked screen did not blank"
    # Banners off (GNOME's NotificationsBox reads show-banners): the
    # list follows, the screen stays dark.
    tuna_gsettings_set "$NL_SCHEMA" show-banners false
    sleep 1
    nl_wake_quiet=$(nl_notify tuna-lock-private "Private Quiet" "PRIVATE-BODY-QUIET" 1) ||
        fail G-NOTIFY-WAKE "Notify failed"
    nl_until wake-quiet 'any(.[]; .showing and .name == "3")' G-NOTIFY-WAKE ||
        fail G-NOTIFY-WAKE "the arrival with banners off did not reach the lock screen's count"
    sleep 1
    cstate '.locked and .idle_blank_alpha == 1' "still blank with banners off" 2 ||
        fail G-NOTIFY-WAKE "a notification woke the screen with show-banners off"
    grep -q 'WakeUpScreen' "$ARTIFACTS/notify-wake-dbus.log" &&
        fail G-NOTIFY-WAKE "WakeUpScreen was sent with show-banners off"
    tuna_gsettings_set "$NL_SCHEMA" show-banners true
    sleep 1
    nl_wake=$(nl_notify tuna-lock-private "Private Wake" "PRIVATE-BODY-WAKE" 1) ||
        fail G-NOTIFY-WAKE "Notify failed"
    nl_ids="$nl_ids $nl_wake_quiet $nl_wake"
    cstate '.locked and .idle_blank_alpha == 0' "a notification woke the locked screen" 3 ||
        fail G-NOTIFY-WAKE "a notification for a source on the lock screen did not wake it"
    nl_shot woken
    nl_end=$(($(date +%s) + 5))
    until grep -q 'org.gnome.ScreenSaver.WakeUpScreen' "$ARTIFACTS/notify-wake-dbus.log"; do
        [ "$(date +%s)" -lt "$nl_end" ] || fail G-NOTIFY-WAKE "org.gnome.ScreenSaver never sent WakeUpScreen"
        sleep 0.3
    done
    kill "$nl_monitor" 2>/dev/null || true
    wait "$nl_monitor" 2>/dev/null || true
    showing "$nl_tree" "Private Wake" && fail G-NOTIFY-WAKE "waking revealed a redacted title"
    cstate '.locked' "still locked after waking" 2 || fail G-NOTIFY-WAKE "waking unlocked the session"
    sleep 4
    cstate '.locked and .idle_blank_alpha == 0' "lightbox stayed off past idle-delay" 2 ||
        fail G-NOTIFY-WAKE "idle fade restarted past idle-delay after notification wake"
    tuna_gsettings_set org.gnome.desktop.session idle-delay "$nl_idle_before"
    tuna_gsettings_set org.gnome.desktop.interface enable-animations "$nl_animations_before"
    pass G-NOTIFY-WAKE "a notification reaching the lock screen's list wakes the blanked screen, keeps the lightbox off past idle-delay, and sends WakeUpScreen, not with show-banners off, and never unlocks"

    # Media players list above the sources (mpris.js, MediaMessage).
    printf '[Desktop Entry]\nName=Tuna Proof Music\nExec=true\nType=Application\n' \
        >"$nl_desktop_dir/tuna-proof-player.desktop"
    : >"$ARTIFACTS/lock-mpris-calls"
    "$PY" "$ROOT/scripts/lib/tuna-mpris-player-stub.py" "$ARTIFACTS/lock-mpris-calls" 120 tunalock \
        >"$ARTIFACTS/lock-mpris.log" 2>&1 &
    nl_player=$!
    nl_until media '[.[] | select(.showing)] | (any(.name == "Tuna Proof Track") and any(.name == "Tuna Proof Artist") and any(.name == "Tuna Proof Music"))' G-NOTIFY-LOCK-MEDIA ||
        fail G-NOTIFY-LOCK-MEDIA "the locked screen does not list the player's track, artist and app"
    button_showing "$nl_tree" "Play" || fail G-NOTIFY-LOCK-MEDIA "the paused player shows no Play control"
    button_showing "$nl_tree" "Next" || fail G-NOTIFY-LOCK-MEDIA "the player shows no Next control"
    nl_shot media
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notify-media-press.json" 20 \
        --press "Play" || fail G-NOTIFY-LOCK-MEDIA "could not press Play"
    nl_end=$(($(date +%s) + 5))
    until grep -q '^call PlayPause ' "$ARTIFACTS/lock-mpris-calls"; do
        [ "$(date +%s)" -lt "$nl_end" ] || fail G-NOTIFY-LOCK-MEDIA "Play on the lock screen did not reach the player"
        sleep 0.3
    done
    nl_until media-playing 'any(.[]; .showing and .name == "Pause" and (.role == "push button" or .role == "button"))' G-NOTIFY-LOCK-MEDIA ||
        fail G-NOTIFY-LOCK-MEDIA "the control did not turn to Pause once the player played"
    gsettings get "$NL_SCHEMA" application-children | grep -q "'tuna-proof-player'" ||
        fail G-NOTIFY-LOCK-MEDIA "the player's app was not registered in application-children"
    tuna_gsettings_set "$(nl_app tuna-proof-player)" show-in-lock-screen false
    nl_until media-off '(any(.[]; .showing and .name == "Tuna Proof Track")) | not' G-NOTIFY-LOCK-MEDIA ||
        fail G-NOTIFY-LOCK-MEDIA "the app's show-in-lock-screen off left the player on the lock screen"
    tuna_gsettings_set "$(nl_app tuna-proof-player)" show-in-lock-screen true
    nl_until media-on 'any(.[]; .showing and .name == "Tuna Proof Track")' G-NOTIFY-LOCK-MEDIA ||
        fail G-NOTIFY-LOCK-MEDIA "the app's show-in-lock-screen on did not bring the player back"
    kill "$nl_player" 2>/dev/null || true
    wait "$nl_player" 2>/dev/null || true
    nl_until media-gone '(any(.[]; .showing and .name == "Tuna Proof Track")) | not' G-NOTIFY-LOCK-MEDIA ||
        fail G-NOTIFY-LOCK-MEDIA "the player stayed on the lock screen after leaving the bus"
    cstate '.locked' "still locked after the media controls" 2 ||
        fail G-NOTIFY-LOCK-MEDIA "the media controls unlocked the session"
    for nl_key in show-in-lock-screen application-id; do
        tuna_gsettings_reset "$(nl_app tuna-proof-player)" "$nl_key"
    done
    rm -f "$nl_desktop_dir/tuna-proof-player.desktop"
    pass G-NOTIFY-LOCK-MEDIA "a player that can play lists above the sources with its app, track and artist; its controls drive it while locked; its app's show-in-lock-screen and leaving the bus take it away"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1
    sleep 1
    xdotool type --delay 30 "$UNLOCK_PASSWORD"
    xdotool key Return
    cstate '(.locked | not)' "unlocked after notifications" 15 || fail G-NOTIFY-LOCK-LIVE "PAM did not unlock"
    # The critical one leads the queue; its banner plays its sound.
    nl_until unlocked 'any(.[]; .showing and .name == "Replaced With A Much Longer Title")' G-NOTIFY-LOCK-LIVE ||
        fail G-NOTIFY-LOCK-LIVE "the queued critical banner did not show after unlocking"
    nl_mentions "$nl_tree" "Detailed Second Second body" &&
        fail G-NOTIFY-LOCK-LIVE "the lock screen's list outlived the unlock"
    [ "$(nl_sounds)" -gt "$nl_sounds_locked" ] ||
        fail G-NOTIFY-LOCK-LIVE "the critical banner shown after unlocking played no sound"
    grep -q -- '--id message-new-instant --description Notification sound' "$ARTIFACTS/canberra-calls" ||
        fail G-NOTIFY-LOCK-LIVE "the banner's sound-name did not reach the event-sound player"
    pass G-NOTIFY-LOCK-LIVE "arrivals and the global and per-app keys reach the locked screen at once; unlocking takes the list away and the queued critical banner shows with its sound"
    # Take every banner down, earlier gates' included (history keeps
    # them), so each sound below belongs to the banner it waits for. Ids
    # only grow, and history holds the last 50.
    nl_last=$nl_second
    nl_first=$((nl_last > 100 ? nl_last - 100 : 1))
    for nl_id in $(seq "$nl_first" "$nl_last"); do nl_close "$nl_id"; done
    sleep 1

    # Sounds as banners show (unlocked).
    nl_sound_step() { # app summary hints expect(+1|0) message
        nl_before=$(nl_sounds)
        nl_id=$(nl_notify "$1" "$2" "sound body" 1 "$3") || fail G-NOTIFY-SOUND "Notify failed"
        nl_until "sound-$nl_before-$1" "any(.[]; .showing and .name == \"$2\")" G-NOTIFY-SOUND ||
            fail G-NOTIFY-SOUND "no banner for \"$2\""
        sleep 0.5
        [ "$(nl_sounds)" = $((nl_before + $4)) ] || fail G-NOTIFY-SOUND "$5"
        nl_close "$nl_id"
        sleep 1
    }
    nl_sound_step tuna-sound-muted "Muted Sound" "'sound-name': <'bell'>" 0 \
        "enable-sound-alerts off still played a sound"
    nl_sound_step tuna-sound-on "Named Sound" "'sound-name': <'dialog-information'>" 1 \
        "a banner with sound-name played nothing"
    tail -1 "$ARTIFACTS/canberra-calls" | grep -q -- '--id dialog-information --description Notification sound' ||
        fail G-NOTIFY-SOUND "sound-name did not play from the theme"
    nl_sound_step tuna-sound-on "File Sound" "'sound-file': <'/usr/share/sounds/tuna-proof.oga'>" 1 \
        "a banner with sound-file played nothing"
    tail -1 "$ARTIFACTS/canberra-calls" | grep -q -- '--file /usr/share/sounds/tuna-proof.oga --description Notification sound' ||
        fail G-NOTIFY-SOUND "sound-file did not play the file"
    tuna_gsettings_set org.gnome.desktop.sound event-sounds false
    sleep 1
    nl_sound_step tuna-sound-on "Quiet Sound" "'sound-name': <'dialog-information'>" 0 \
        "event-sounds off still played a notification sound"
    tuna_gsettings_set org.gnome.desktop.sound event-sounds true
    pass G-NOTIFY-SOUND "a banner plays its sound-name, else its sound-file, through the event-sound player as it shows; enable-sound-alerts or event-sounds off keeps it silent"

    # CloseNotification dismissed the earlier banners but retained history,
    # including its long-word cards. Add fresh summaries so this gate can
    # distinguish an enabled source from the app still switched off.
    nl_listed=$(nl_notify tuna-lock-private "Listed Summary" "listed body" 1) ||
        fail G-NOTIFY-RESTORE "Notify failed"
    nl_off_again=$(nl_notify tuna-lock-off "Off Again" "OFF-AGAIN-BODY" 1) ||
        fail G-NOTIFY-RESTORE "Notify failed"
    sleep 1
    # The last sound banner can still own a pointer grab. Open through the
    # actual message-tray binding rather than clicking through that grab.
    xdotool key super+v
    sleep 2
    nl_shot restore-menu
    nl_until restore-disabled '[.[] | select(.showing)] | (any(.name == "Clear all notifications") and any(.name == "Listed Summary"))' G-NOTIFY-RESTORE ||
        fail G-NOTIFY-RESTORE "the date menu does not list the history"
    nl_mentions "$nl_tree" "Off Again" &&
        fail G-NOTIFY-RESTORE "a disabled app's notification reached the list"
    tuna_gsettings_set "$(nl_app tuna-lock-off)" enable true
    nl_until restored '[.[] | select(.showing)] | (any(.name == "Clear all notifications") and any(.name == "Off Again"))' G-NOTIFY-RESTORE ||
        fail G-NOTIFY-RESTORE "enabling the app did not bring its notification back to the list"
    nl_shot restored
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notify-restore-cleared.json" 20 \
        --press "Clear all notifications" || fail G-NOTIFY-RESTORE "could not press Clear"
    xdotool key Escape
    sleep 2
    nl_dump restored-closed G-NOTIFY-RESTORE
    showing "$nl_tree" "Off Again" && fail G-NOTIFY-RESTORE "a restored notification showed a banner"
    nl_close "$nl_listed"
    nl_close "$nl_off_again"
    pass G-NOTIFY-RESTORE "a disabled app's notification stays out of the list; enabling the app brings it back at once, with no banner"
    # Expanded banners: collapsed is one body line and no actions.
    tuna_gsettings_set "$(nl_app tuna-expand-forced)" force-expanded true
    nl_long="A long body that runs on well past the single line a collapsed banner keeps, so only an expanded banner shows the rest of it."
    nl_body_h() { # tree: the body label's height
        jq -r --arg b "$nl_long" '[.[] | select(.showing and .name == $b and .role == "label" and .bounds != null) | .bounds[3]][0] // empty' "$1"
    }
    nl_expand_step() { # app summary urgency expect(collapsed|expanded) message
        xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
        nl_id=$(nl_notify "$1" "$2" "$nl_long" "$3" "" 0 "['reply', 'Reply']") ||
            fail G-NOTIFY-EXPANDED "Notify failed"
        nl_until "expand-$1-$3" "any(.[]; .showing and .name == \"$2\")" G-NOTIFY-EXPANDED ||
            fail G-NOTIFY-EXPANDED "no banner for \"$2\""
        sleep 0.5
        nl_dump "expand-$1-$3" G-NOTIFY-EXPANDED
        nl_h=$(nl_body_h "$nl_tree")
        [ -n "$nl_h" ] || fail G-NOTIFY-EXPANDED "\"$2\" shows no body"
        if [ "$4" = expanded ]; then
            button_showing "$nl_tree" "Reply" || fail G-NOTIFY-EXPANDED "$5: no action button"
            [ "$nl_h" -gt $((nl_line_h * 3 / 2)) ] ||
                fail G-NOTIFY-EXPANDED "$5: the body is $nl_h px, one line is $nl_line_h px"
        else
            button_showing "$nl_tree" "Reply" && fail G-NOTIFY-EXPANDED "$5: the action shows collapsed"
            nl_line_h=$nl_h
        fi
        nl_shot "expand-$1-$3"
    }
    nl_expand_step tuna-expand-plain "Plain Banner" 1 collapsed "a plain banner opened expanded"
    nl_focused() { # name: a jq filter, the focused message of that name
        printf 'any(.[]; .showing and .focused and .name == "%s")' "$1"
    }
    jq -e "$(nl_focused "Plain Banner")" "$nl_tree" >/dev/null &&
        fail G-NOTIFY-HOVER-FOCUS "the banner took the keyboard before the pointer came onto it"
    # The pointer onto the banner expands it, and holds it there.
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 60
    nl_until expand-hover 'any(.[]; .showing and .name == "Reply" and (.role == "push button" or .role == "button"))' G-NOTIFY-EXPANDED ||
        fail G-NOTIFY-EXPANDED "the pointer on a banner did not expand it"
    nl_hover_h=$(nl_body_h "$nl_tree")
    [ "${nl_hover_h:-0}" -gt $((nl_line_h * 3 / 2)) ] ||
        fail G-NOTIFY-EXPANDED "hover showed the actions but the body stayed ${nl_hover_h:-0} px"
    nl_shot expand-hover
    nl_until hover-focus "$(nl_focused "Plain Banner")" G-NOTIFY-HOVER-FOCUS ||
        fail G-NOTIFY-HOVER-FOCUS "the banner under the pointer has no keyboard focus"
    sleep 5
    nl_dump expand-held G-NOTIFY-EXPANDED
    showing "$nl_tree" "Plain Banner" || fail G-NOTIFY-EXPANDED "the banner under the pointer timed out"
    # Off it, the banner goes.
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
    sleep 1.5
    nl_dump expand-left G-NOTIFY-EXPANDED
    showing "$nl_tree" "Plain Banner" && fail G-NOTIFY-EXPANDED "the banner stayed once the pointer left it"
    nl_close "$nl_id"
    sleep 1
    nl_expand_step tuna-expand-forced "Forced Banner" 1 expanded "force-expanded"
    nl_close "$nl_id"
    sleep 1
    nl_expand_step tuna-expand-plain "Critical Banner" 2 expanded "a critical banner"
    nl_close "$nl_id"
    sleep 1
    # The key is read as each banner shows.
    tuna_gsettings_set "$(nl_app tuna-expand-forced)" force-expanded false
    sleep 1
    nl_expand_step tuna-expand-forced "Unforced Banner" 1 collapsed "force-expanded off still opened expanded"
    nl_close "$nl_id"
    sleep 1
    pass G-NOTIFY-EXPANDED "banners open collapsed (one body line, no actions) unless critical or force-expanded, read as each shows; the pointer expands a banner and holds it until it leaves"

    # Date-menu cards, opened with Super+V while a hovered banner holds the
    # keyboard: that focus is not modal. Every earlier notification is
    # closed, so the list holds this one alone.
    nl_expand_step tuna-expand-plain "Listed Banner" 1 collapsed "a plain banner opened expanded"
    nl_card=$nl_id
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 60
    nl_until hover-again "$(nl_focused "Listed Banner")" G-NOTIFY-HOVER-FOCUS ||
        fail G-NOTIFY-HOVER-FOCUS "the second banner under the pointer has no keyboard focus"
    xdotool key super+v
    nl_until hover-menu 'any(.[]; .showing and .name == "Clear all notifications")' G-NOTIFY-HOVER-FOCUS ||
        fail G-NOTIFY-HOVER-FOCUS "Super+V did nothing while a hovered banner had the keyboard"
    pass G-NOTIFY-HOVER-FOCUS "the pointer coming onto a shown banner gives it the keyboard focus, which it did not have before, and Super+V still opens the date menu"
    # The open menu hides the banner, so what shows is the card.
    nl_until list-collapsed 'any(.[]; .showing and .name == "Expand")' G-NOTIFY-LIST-EXPANDED ||
        fail G-NOTIFY-LIST-EXPANDED "the card has no expand button"
    button_showing "$nl_tree" "Reply" &&
        fail G-NOTIFY-LIST-EXPANDED "the collapsed card shows its action"
    nl_card_h=$(nl_body_h "$nl_tree")
    [ -n "$nl_card_h" ] && [ "$nl_card_h" -le $((nl_line_h * 3 / 2)) ] ||
        fail G-NOTIFY-LIST-EXPANDED "the collapsed card's body is ${nl_card_h:-0} px, one line is $nl_line_h px"
    nl_shot list-collapsed
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notify-list-expand.json" 20 \
        --press "Expand" || fail G-NOTIFY-LIST-EXPANDED "could not press Expand"
    nl_until list-expanded 'any(.[]; .showing and .name == "Reply" and (.role == "push button" or .role == "button"))' G-NOTIFY-LIST-EXPANDED ||
        fail G-NOTIFY-LIST-EXPANDED "expanding the card did not show its action"
    nl_card_h=$(nl_body_h "$nl_tree")
    [ "${nl_card_h:-0}" -gt $((nl_line_h * 3 / 2)) ] ||
        fail G-NOTIFY-LIST-EXPANDED "the expanded card's body stayed ${nl_card_h:-0} px"
    nl_shot list-expanded
    gdbus monitor --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications >"$ARTIFACTS/notify-list-signals.log" 2>&1 &
    nl_monitor=$!
    sleep 1
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notify-list-reply.json" 20 \
        --press "Reply" || fail G-NOTIFY-LIST-EXPANDED "could not press the card's action"
    nl_until list-acted '(any(.[]; .showing and .name == "Listed Banner")) | not' G-NOTIFY-LIST-EXPANDED ||
        fail G-NOTIFY-LIST-EXPANDED "the card stayed after its action"
    kill "$nl_monitor" 2>/dev/null || true
    wait "$nl_monitor" 2>/dev/null || true
    grep -q "ActionInvoked (uint32 $nl_card, 'reply')" "$ARTIFACTS/notify-list-signals.log" ||
        fail G-NOTIFY-LIST-EXPANDED "the card's action did not reach the sender"
    xdotool key Escape
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
    sleep 1
    pass G-NOTIFY-LIST-EXPANDED "a date-menu card opens on one body line with no actions; its expand button shows the rest and the action, which reaches the sender and takes the card away"

    # Activating a card (messageTray.js activate): the notification has a
    # default action, and is alone in the list again. The menu opens on
    # its banner, which it hides.
    gdbus monitor --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications >"$ARTIFACTS/notify-activate-signals.log" 2>&1 &
    nl_monitor=$!
    sleep 1
    nl_card=$(nl_notify tuna-expand-plain "Default Card" "$nl_long" 1 "" 0 "['default', '', 'reply', 'Reply']") ||
        fail G-NOTIFY-LIST-ACTIVATE "Notify failed"
    sleep 1
    xdotool key super+v
    nl_until activate-listed 'any(.[]; .showing and .name == "Clear all notifications") and any(.[]; .showing and .name == "Default Card")' G-NOTIFY-LIST-ACTIVATE ||
        fail G-NOTIFY-LIST-ACTIVATE "the date menu does not list the notification"
    sleep 1
    # Control: a click on the expand button expands the card only.
    nl_at=$(nl_card_point activate-expand "Default Card" Expand) ||
        fail G-NOTIFY-LIST-ACTIVATE "the card's expand button has no place on screen"
    nl_click activate-expand "$nl_at"
    nl_until activate-expanded 'any(.[]; .showing and .name == "Reply" and (.role == "push button" or .role == "button"))' G-NOTIFY-LIST-ACTIVATE ||
        fail G-NOTIFY-LIST-ACTIVATE "a click on the expand button did not expand the card"
    sleep 1
    nl_dump activate-expanded G-NOTIFY-LIST-ACTIVATE
    showing "$nl_tree" "Default Card" ||
        fail G-NOTIFY-LIST-ACTIVATE "a click on the expand button took the card away"
    grep -q "ActionInvoked (uint32 $nl_card," "$ARTIFACTS/notify-activate-signals.log" &&
        fail G-NOTIFY-LIST-ACTIVATE "a click on the expand button activated the notification"
    nl_at=$(nl_card_point activate-body "Default Card") ||
        fail G-NOTIFY-LIST-ACTIVATE "the card has no place on screen"
    nl_click activate-body "$nl_at"
    nl_until activate-gone '(any(.[]; .showing and .name == "Default Card")) | not' G-NOTIFY-LIST-ACTIVATE ||
        fail G-NOTIFY-LIST-ACTIVATE "the card stayed after a click on it"
    sleep 1
    [ "$(grep -c "ActionInvoked (uint32 $nl_card, 'default')" "$ARTIFACTS/notify-activate-signals.log")" = 1 ] ||
        fail G-NOTIFY-LIST-ACTIVATE "the click did not reach the sender as one default action"
    xdotool key Escape
    xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
    sleep 1
    # Acted on from its banner (critical: it opens expanded), it is not in
    # the list, which still holds the low-urgency one filed before it.
    nl_kept=$(nl_notify tuna-lock-private "Kept Card" "kept body" 0) ||
        fail G-NOTIFY-LIST-ACTIVATE "Notify failed"
    nl_card=$(nl_notify tuna-expand-plain "Acted Banner" "acted body" 2 "" 0 "['reply', 'Reply']") ||
        fail G-NOTIFY-LIST-ACTIVATE "Notify failed"
    nl_until activate-banner 'any(.[]; .showing and .name == "Reply" and (.role == "push button" or .role == "button"))' G-NOTIFY-LIST-ACTIVATE ||
        fail G-NOTIFY-LIST-ACTIVATE "the banner shows no action"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notify-activate-reply.json" 20 \
        --press "Reply" || fail G-NOTIFY-LIST-ACTIVATE "could not press the banner's action"
    nl_until activate-banner-gone '(any(.[]; .showing and .name == "Acted Banner")) | not' G-NOTIFY-LIST-ACTIVATE ||
        fail G-NOTIFY-LIST-ACTIVATE "the banner stayed after its action"
    xdotool key super+v
    nl_until activate-kept 'any(.[]; .showing and .name == "Kept Card")' G-NOTIFY-LIST-ACTIVATE ||
        fail G-NOTIFY-LIST-ACTIVATE "the date menu does not list the notification not acted on"
    showing "$nl_tree" "Acted Banner" &&
        fail G-NOTIFY-LIST-ACTIVATE "the date menu lists the notification acted on from its banner"
    nl_shot activate-kept
    kill "$nl_monitor" 2>/dev/null || true
    wait "$nl_monitor" 2>/dev/null || true
    grep -q "ActionInvoked (uint32 $nl_card, 'reply')" "$ARTIFACTS/notify-activate-signals.log" ||
        fail G-NOTIFY-LIST-ACTIVATE "the banner's action did not reach the sender"
    xdotool key Escape
    sleep 1
    nl_close "$nl_kept"
    pass G-NOTIFY-LIST-ACTIVATE "a pointer click on a date-menu card sends its default action once and takes the card away, a click on its expand button only expands it; a notification acted on from its banner is not listed"

    # The date menu's media section (messageList.js MessageView
    # _setupMpris, #1037): the player above the notifications, live.
    printf '[Desktop Entry]\nName=Tuna Proof Music\nExec=true\nType=Application\n' \
        >"$nl_desktop_dir/tuna-proof-player.desktop"
    : >"$ARTIFACTS/calendar-mpris-calls"
    "$PY" "$ROOT/scripts/lib/tuna-mpris-player-stub.py" "$ARTIFACTS/calendar-mpris-calls" 120 tunacalendar \
        >"$ARTIFACTS/calendar-mpris.log" 2>&1 &
    nl_player=$!
    nl_below=$(nl_notify tuna-lock-private "Below The Player" "calendar body" 1) ||
        fail G-NOTIFY-CALENDAR-MEDIA "Notify failed"
    sleep 1
    xdotool key super+v
    sleep 2
    nl_until calendar-media '[.[] | select(.showing)] | (any(.name == "Tuna Proof Track") and any(.name == "Tuna Proof Artist") and any(.name == "Tuna Proof Music") and any(.name == "Below The Player"))' G-NOTIFY-CALENDAR-MEDIA ||
        fail G-NOTIFY-CALENDAR-MEDIA "the date menu does not list the player's track, artist and app beside the notification"
    jq -e '([.[] | select(.showing and .name == "Tuna Proof Track" and .bounds != null) | .bounds[1]] | min) < ([.[] | select(.showing and .name == "Below The Player" and .bounds != null) | .bounds[1]] | min)' "$nl_tree" >/dev/null ||
        fail G-NOTIFY-CALENDAR-MEDIA "the player's message is not above the notifications"
    button_showing "$nl_tree" "Play" || fail G-NOTIFY-CALENDAR-MEDIA "the paused player shows no Play control"
    button_showing "$nl_tree" "Previous" || fail G-NOTIFY-CALENDAR-MEDIA "the player shows no Previous control"
    button_showing "$nl_tree" "Next" || fail G-NOTIFY-CALENDAR-MEDIA "the player shows no Next control"
    nl_shot calendar-media
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notify-calendar-media-press.json" 20 \
        --press "Play" || fail G-NOTIFY-CALENDAR-MEDIA "could not press Play"
    nl_end=$(($(date +%s) + 5))
    until grep -q '^call PlayPause ' "$ARTIFACTS/calendar-mpris-calls"; do
        [ "$(date +%s)" -lt "$nl_end" ] || fail G-NOTIFY-CALENDAR-MEDIA "Play in the date menu did not reach the player"
        sleep 0.3
    done
    nl_until calendar-media-playing 'any(.[]; .showing and .name == "Pause" and (.role == "push button" or .role == "button"))' G-NOTIFY-CALENDAR-MEDIA ||
        fail G-NOTIFY-CALENDAR-MEDIA "the control did not turn to Pause once the player played"
    tuna_gsettings_set "$(nl_app tuna-proof-player)" enable false
    nl_until calendar-media-off '(any(.[]; .showing and .name == "Tuna Proof Track")) | not' G-NOTIFY-CALENDAR-MEDIA ||
        fail G-NOTIFY-CALENDAR-MEDIA "the app's enable off left the player in the date menu"
    tuna_gsettings_set "$(nl_app tuna-proof-player)" enable true
    nl_until calendar-media-on 'any(.[]; .showing and .name == "Tuna Proof Track")' G-NOTIFY-CALENDAR-MEDIA ||
        fail G-NOTIFY-CALENDAR-MEDIA "the app's enable on did not bring the player back"
    kill "$nl_player" 2>/dev/null || true
    wait "$nl_player" 2>/dev/null || true
    nl_until calendar-media-gone '(any(.[]; .showing and .name == "Tuna Proof Track")) | not' G-NOTIFY-CALENDAR-MEDIA ||
        fail G-NOTIFY-CALENDAR-MEDIA "the player stayed in the date menu after leaving the bus"
    xdotool key Escape
    sleep 1
    nl_close "$nl_below"
    for nl_key in enable application-id; do
        tuna_gsettings_reset "$(nl_app tuna-proof-player)" "$nl_key"
    done
    rm -f "$nl_desktop_dir/tuna-proof-player.desktop"
    pass G-NOTIFY-CALENDAR-MEDIA "a player that can play lists in the date menu above the notifications with its app, track and artist; its controls drive it; its app's enable and leaving the bus take it away"

    # As found for the gates after.
    for nl_id in $NL_APPS; do
        for nl_key in enable enable-sound-alerts show-in-lock-screen details-in-lock-screen force-expanded application-id; do
            tuna_gsettings_reset "$(nl_app "$nl_id")" "$nl_key"
        done
        rm -f "$nl_desktop_dir/$nl_id.desktop"
    done
    tuna_gsettings_set "$NL_SCHEMA" application-children "$nl_children_before"
    tuna_gsettings_reset "$NL_SCHEMA" show-in-lock-screen
    tuna_gsettings_set "$NL_SCHEMA" show-banners "$nl_banners_before"
    tuna_gsettings_set org.gnome.desktop.sound event-sounds "$nl_event_sounds_before"
}
