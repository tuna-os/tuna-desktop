#!/bin/sh
# Sourced by tuna-gtk-shell-proof for its focused --keyring-prompter-only
# run (#1188, parity row P-SY-19). Requires that harness's private bus, GTK
# shell and helpers (pass, fail, cstate, showing, hidden, button_showing,
# scrot, px, $PY, $ROOT, $ARTIFACTS, $LOG, $WID, $WIDTH, $HEIGHT).
#
# GNOME 51 components/keyring.js on gcr's system prompter: gnome-keyring
# and other gcr clients ask org.gnome.keyring.SystemPrompter for a
# password, a new password with a confirmation, a choice or a yes/no, and
# the shell shows a system-modal dialog over the dimmed screen. The client
# is a fixture that speaks gcr's prompter protocol with its own
# implementation of the sx-aes-1 secret exchange (keyring_sx_aes.py, checked
# against libgcr); the password the user types reaches it only encrypted.
#
# keyring_real_clients_proof then drives the real clients through the same
# dialog (#2572): gnome-keyring-daemon, gcr-ssh-agent and pinentry-gnome3.

# keyring_has_gnome_sizes DUMP: the new-password dialog of an accessible tree
# has the sizes measured on GNOME 51 (#2673): the title's width, the entries and
# the gap between them, and the buttons. The button's AT-SPI role name depends
# on the installed version, as in button_showing.
keyring_has_gnome_sizes() {
    jq -en --slurpfile dump "$1" \
        --slurpfile gnome "$ROOT/tests/gnome-reference/keyring-prompt-reference.json" '
        def shown($name): first($dump[0][] | select(.showing and .bounds and .name == $name)) | .bounds;
        def near($a; $b): ($a - $b) | fabs <= 1;
        $gnome[0].states["25c-keyring-new"] as $g
        | shown("Password") as $first | shown("Confirm Password") as $second
        | first($dump[0][] | select(.showing and .bounds and .name == "Cancel"
            and (.role == "push button" or .role == "button"))).bounds as $cancel
        | near(shown("Choose password for new keyring")[2]; $g.title.rect[2])
            and near($first[2]; $g.entries[0].rect[2]) and near($first[3]; $g.entries[0].rect[3])
            and near($second[1] - $first[1]; $g.entries[1].rect[1] - $g.entries[0].rect[1])
            and near($cancel[2]; $g.buttons[0].rect[2]) and near($cancel[3]; $g.buttons[0].rect[3])' >/dev/null
}

keyring_prompter_proof() {
    kp_marker="$ARTIFACTS/keyring-prompter.marker"
    kp_probe="$ROOT/scripts/lib/tuna-keyring-prompter-probe.py"
    kp_wait() {
        end=$(($(date +%s) + ${2:-20}))
        while [ "$(date +%s)" -le "$end" ]; do
            grep -q "$1" "$kp_marker" && return 0
            sleep 0.3
        done
        return 1
    }
    # kp_dialog N: the dialog's layer surface is mapped (1) or gone (0).
    kp_dialog() {
        cstate "[.layers[] | select(.namespace == \"tuna-keyring-prompt\")] | length == $1" "keyring dialog $1" 15
    }
    kp_start() {
        : >"$kp_marker"
        "$PY" "$kp_probe" "$kp_marker" "$1" >"$ARTIFACTS/keyring-$1.log" 2>&1 &
        kp_pid=$!
    }
    kp_end() {
        wait "$kp_pid" 2>/dev/null || fail G-KEYRING-PROMPTER "the fixture failed ($(tail -3 "$ARTIFACTS/keyring-$1.log" | tr '\n' ' '))"
    }
    kp_note() {
        sed -n "s/^$1 //p" "$kp_marker" | head -1
    }
    kp_dump() {
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-keyring-$1.json" 20 ||
            fail G-KEYRING-PROMPTER "accessibility dump failed ($1)"
    }
    kp_dialog 0 || fail G-KEYRING-PROMPTER "a keyring dialog showed before any client asked"
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner org.gnome.keyring.SystemPrompter >/dev/null 2>&1 ||
        fail G-KEYRING-PROMPTER "nothing owns org.gnome.keyring.SystemPrompter"
    scrot "$ARTIFACTS/keyring-before.png" >/dev/null
    kp_corner_x=$((WIDTH - 40))
    kp_corner_y=$((HEIGHT - 40))
    kp_before="$(px "$ARTIFACTS/keyring-before.png" "$kp_corner_x" "$kp_corner_y")"

    # A password prompt with a message, a description and a choice.
    kp_start password
    kp_wait '^begun' || fail G-KEYRING-PROMPTER "the fixture never began prompting ($(cat "$kp_marker"))"
    kp_dialog 1 || fail G-KEYRING-PROMPTER "PerformPrompt did not show the dialog"
    sleep 1
    kp_dump password
    kp_a11y="$ARTIFACTS/a11y-keyring-password.json"
    showing "$kp_a11y" "Unlock Login keyring" || fail G-KEYRING-PROMPTER "the message is not the dialog's title"
    showing "$kp_a11y" 'An application wants access to the keyring “Login”, but it is locked.' ||
        fail G-KEYRING-PROMPTER "the description is missing"
    showing "$kp_a11y" "Password" || fail G-KEYRING-PROMPTER "no password entry"
    hidden "$kp_a11y" "Confirm Password" || fail G-KEYRING-PROMPTER "a confirmation entry shows for an existing password"
    button_showing "$kp_a11y" "Unlock" || fail G-KEYRING-PROMPTER "the client's continue label (Unlock, mnemonic dropped) is not a button"
    button_showing "$kp_a11y" "Cancel" || fail G-KEYRING-PROMPTER "no Cancel button"
    jq -e 'any(.[]; (.role | test("check")) and .name == "Automatically unlock this keyring whenever I'"'"'m logged in" and .showing)' \
        "$kp_a11y" >/dev/null || fail G-KEYRING-PROMPTER "the choice check box is missing"
    cstate "[.layers[] | select(.namespace == \"tuna-keyring-prompt\")][0].rect == [0, 0, $WIDTH, $HEIGHT]" \
        "dialog covers the screen" 5 || fail G-KEYRING-PROMPTER "the dialog does not cover the screen"
    scrot "$ARTIFACTS/keyring-password.png" >/dev/null
    kp_after="$(px "$ARTIFACTS/keyring-password.png" "$kp_corner_x" "$kp_corner_y")"
    kp_sum() { echo "$1" | awk '{print $1 + $2 + $3}'; }
    [ "$(kp_sum "$kp_before")" -ge 60 ] ||
        fail G-KEYRING-PROMPTER "the desktop at the corner is too dark to tell a dimmed screen ($kp_before)"
    [ "$(($(kp_sum "$kp_after") * 100))" -le "$(($(kp_sum "$kp_before") * 40))" ] ||
        fail G-KEYRING-PROMPTER "the screen is not dimmed behind the dialog (corner $kp_before -> $kp_after)"
    xdotool type --delay 30 "hunter2-Pass"
    xdotool key Tab
    xdotool key space
    xdotool key shift+Tab
    xdotool key Return
    kp_wait '^reply yes' || fail G-KEYRING-PROMPTER "the password was not answered ($(cat "$kp_marker"))"
    [ "$(kp_note secret)" = "hunter2-Pass" ] ||
        fail G-KEYRING-PROMPTER "the client got \"$(kp_note secret)\", not what was typed"
    grep -q '^props .*choice-chosen=True' "$kp_marker" || fail G-KEYRING-PROMPTER "the ticked choice did not come back"
    grep -q '^props .*password-strength=' "$kp_marker" || fail G-KEYRING-PROMPTER "no password strength came back"
    kp_wait '^done' || fail G-KEYRING-PROMPTER "StopPrompting was not answered with PromptDone"
    kp_end password
    kp_dialog 0 || fail G-KEYRING-PROMPTER "the dialog stayed after StopPrompting"

    # A new password needs a confirmation that matches; the client may ask
    # again with a warning of its own.
    kp_start new
    kp_wait '^begun' || fail G-KEYRING-PROMPTER "the new-password fixture never began ($(cat "$kp_marker"))"
    kp_dialog 1 || fail G-KEYRING-PROMPTER "the new-password dialog did not show"
    sleep 1
    kp_dump new
    showing "$ARTIFACTS/a11y-keyring-new.json" "Confirm Password" ||
        fail G-KEYRING-PROMPTER "a new password shows no confirmation entry"
    scrot "$ARTIFACTS/keyring-new.png" >/dev/null
    keyring_has_gnome_sizes "$ARTIFACTS/a11y-keyring-new.json" ||
        fail G-KEYRING-PROMPTER "the new-password dialog does not have GNOME 51's sizes ($(jq -c '[.[] | select(.showing and .bounds) | [.name, .bounds]]' "$ARTIFACTS/a11y-keyring-new.json" | head -c 900))"
    xdotool type --delay 30 "abc"
    xdotool key Return
    xdotool type --delay 30 "abd"
    xdotool key Return
    sleep 1.5
    kp_dump new-mismatch
    showing "$ARTIFACTS/a11y-keyring-new-mismatch.json" "Passwords do not match" ||
        fail G-KEYRING-PROMPTER "mismatched passwords did not say so"
    grep -q '^reply' "$kp_marker" && fail G-KEYRING-PROMPTER "mismatched passwords were sent to the client"
    xdotool key ctrl+a
    xdotool type --delay 30 "good-pass-1"
    xdotool key Return
    xdotool key ctrl+a
    xdotool type --delay 30 "good-pass-1"
    xdotool key Return
    kp_wait '^reply yes' || fail G-KEYRING-PROMPTER "the matching new password was not answered ($(cat "$kp_marker"))"
    [ "$(kp_note secret)" = "good-pass-1" ] ||
        fail G-KEYRING-PROMPTER "the client got \"$(kp_note secret)\" for the new password"
    kp_wait '^shown2' || fail G-KEYRING-PROMPTER "the client's second prompt did not show"
    sleep 1.5
    kp_dump new2
    showing "$ARTIFACTS/a11y-keyring-new2.json" "The passwords were too weak. Try again." ||
        fail G-KEYRING-PROMPTER "the client's warning is not shown on its second prompt"
    xdotool type --delay 30 "x1"
    xdotool key Return
    xdotool type --delay 30 "x1"
    xdotool key Return
    kp_wait '^reply2 yes' || fail G-KEYRING-PROMPTER "the second new password was not answered ($(cat "$kp_marker"))"
    [ "$(kp_note secret2)" = "x1" ] || fail G-KEYRING-PROMPTER "the client got \"$(kp_note secret2)\" the second time"
    kp_wait '^done' || fail G-KEYRING-PROMPTER "the new-password client never got PromptDone"
    kp_end new
    kp_dialog 0 || fail G-KEYRING-PROMPTER "the new-password dialog stayed"

    # A confirm prompt has no entries and the client's own button labels;
    # Continue answers yes, Escape no.
    kp_start confirm
    kp_wait '^begun' || fail G-KEYRING-PROMPTER "the confirm fixture never began ($(cat "$kp_marker"))"
    kp_dialog 1 || fail G-KEYRING-PROMPTER "the confirm dialog did not show"
    sleep 1
    kp_dump confirm
    kp_a11y="$ARTIFACTS/a11y-keyring-confirm.json"
    showing "$kp_a11y" "Replace keyring?" || fail G-KEYRING-PROMPTER "the confirm message is missing"
    button_showing "$kp_a11y" "Replace" || fail G-KEYRING-PROMPTER "the client's continue label is missing"
    button_showing "$kp_a11y" "Keep" || fail G-KEYRING-PROMPTER "the client's cancel label is missing"
    hidden "$kp_a11y" "Password" || fail G-KEYRING-PROMPTER "a confirm prompt shows a password entry"
    xdotool key Return
    kp_wait '^reply yes' || fail G-KEYRING-PROMPTER "Continue on a confirm prompt did not answer yes ($(cat "$kp_marker"))"
    kp_wait '^shown2' || fail G-KEYRING-PROMPTER "the second confirm did not show"
    sleep 1
    kp_dump confirm2
    showing "$ARTIFACTS/a11y-keyring-confirm2.json" "Delete keyring?" || fail G-KEYRING-PROMPTER "the second confirm message is missing"
    xdotool key Escape
    kp_wait '^reply2 no' || fail G-KEYRING-PROMPTER "Escape on a confirm prompt did not answer no ($(cat "$kp_marker"))"
    kp_wait '^done' || fail G-KEYRING-PROMPTER "the confirm client never got PromptDone"
    kp_end confirm
    kp_dialog 0 || fail G-KEYRING-PROMPTER "the confirm dialog stayed"

    # A client that has its answer and hangs cannot hold the screen: Escape
    # closes the dialog without its StopPrompting.
    kp_start quiet
    kp_dialog 1 || fail G-KEYRING-PROMPTER "the quiet client's dialog did not show"
    sleep 1
    xdotool key Return
    kp_wait '^reply yes' || fail G-KEYRING-PROMPTER "the quiet client was not answered ($(cat "$kp_marker"))"
    kp_dialog 1 || fail G-KEYRING-PROMPTER "the dialog closed before the client stopped or the user cancelled"
    xdotool key Escape
    kp_dialog 0 || fail G-KEYRING-PROMPTER "Escape did not close a dialog whose client went quiet"
    grep -q '^done' "$kp_marker" && fail G-KEYRING-PROMPTER "the quiet client stopped before Escape was judged"
    kp_end quiet
    grep -q "keyring prompt callback" "$LOG" &&
        fail G-KEYRING-PROMPTER "the shell could not call a client back ($(grep 'keyring prompt callback' "$LOG" | head -2))"
    pass G-KEYRING-PROMPTER "a gcr client's password, new-password (with a confirmation that must match) and confirm prompts show GNOME's dialog over a dimmed screen with the client's message, labels, warning and choice; its title, entries and buttons have the sizes measured on GNOME 51; Continue, Escape and StopPrompting answer them; Escape closes the dialog of a client that went quiet; the password reaches the client through the sx-aes-1 exchange"

    # Isolation: another client cannot answer, change or stop this client's
    # prompt or take its turn, and a process that watches the bus sees
    # ciphertext only.
    kp_start isolation
    kp_wait '^shown' || fail G-KEYRING-ISOLATION "client A's prompt never showed ($(cat "$kp_marker"))"
    kp_wait '^b-queued' 30 || fail G-KEYRING-ISOLATION "the second client was not queued ($(cat "$kp_marker"))"
    grep -q '^b-perform-refused' "$kp_marker" ||
        fail G-KEYRING-ISOLATION "another client could perform A's prompt ($(cat "$kp_marker"))"
    grep -q '^b-stop-ignored' "$kp_marker" || fail G-KEYRING-ISOLATION "stopping A's prompt from another client was not ignored"
    kp_dialog 1 || fail G-KEYRING-ISOLATION "A's dialog went away"
    kp_dump isolation
    showing "$ARTIFACTS/a11y-keyring-isolation.json" "Isolation: A's prompt" ||
        fail G-KEYRING-ISOLATION "the dialog does not show A's prompt"
    hidden "$ARTIFACTS/a11y-keyring-isolation.json" "B takes over" ||
        fail G-KEYRING-ISOLATION "another client changed what the dialog says"
    xdotool type --delay 30 "isolation-secret-7"
    xdotool key Return
    kp_wait '^monitor-' 40 || fail G-KEYRING-ISOLATION "the fixture never finished ($(cat "$kp_marker"))"
    kp_wait '^monitor-cannot-decrypt\|^monitor-DECRYPTED' 20 || true
    kp_end isolation
    [ "$(kp_note a-secret)" = "isolation-secret-7" ] ||
        fail G-KEYRING-ISOLATION "client A got \"$(kp_note a-secret)\", not what was typed"
    grep -q '^b-ready' "$kp_marker" || fail G-KEYRING-ISOLATION "client B never got its turn after A stopped ($(cat "$kp_marker"))"
    grep -q '^b-own-key' "$kp_marker" || fail G-KEYRING-ISOLATION "client B was given A's key ($(cat "$kp_marker"))"
    grep -q '^monitor-clean' "$kp_marker" ||
        fail G-KEYRING-ISOLATION "a process watching the bus saw the password ($(cat "$kp_marker"))"
    grep -q '^monitor-cannot-decrypt' "$kp_marker" ||
        fail G-KEYRING-ISOLATION "a process watching the bus decrypted the password ($(cat "$kp_marker"))"
    kp_dialog 0 || fail G-KEYRING-ISOLATION "the dialog stayed after both clients stopped"
    pass G-KEYRING-ISOLATION "a second client cannot perform, stop or take over another client's prompt, waits for its turn and gets its own key; a process watching the bus sees the exchange but neither the password nor a way to decrypt it"
}

# keyring_caps_layout DUMP: the distance from the last entry down to the
# Cancel button, and with the Caps Lock warning showing its place between
# them: "GAP" or "GAP TOP BOTTOM SHIFT", all from the entry's reported top.
# SHIFT is how far right of the centred warning's middle the centred
# entry's reported middle is.
keyring_caps_layout() {
    jq -r '
        def shown($name): first(.[] | select(.showing and .bounds and .name == $name)).bounds;
        shown("Confirm Password") as $entry
        | first(.[] | select(.showing and .bounds and .name == "Cancel"
            and (.role == "push button" or .role == "button"))).bounds as $cancel
        | [$cancel[1] - $entry[1],
            ((first(.[] | select(.showing and .bounds and .name == "Caps lock is on")).bounds // empty)
                | .[1] - $entry[1], .[1] + .[3] - $entry[1],
                  ($entry[0] + $entry[2] / 2 - .[0] - .[2] / 2 | round))]
        | join(" ")' "$1"
}

# keyring_caps_between OFF ON: with the lock on, the warning starts 8px under
# the 43px entry (keyring_dialog.rs FIELD_SPACING) and ends above the button,
# which moved down. GTK 4.14 reports a widget's origin at its content box, so
# the padded entry (style.css: 12px 9px) then reads 12px low and 9px right;
# newer GTK reads it where it is (SHIFT 0).
keyring_caps_between() {
    echo "$1 $2" | awk 'NF == 5 {
        inset = ($5 >= 8 && $5 <= 10) ? 12 : ($5 >= -1 && $5 <= 1) ? 0 : -100
        off = $3 + inset - (43 + 8)
        if ($2 > $1 && off >= -1 && off <= 1 && $4 > $3 && $4 < $2) ok = 1
    } END { exit !ok }'
}

# GNOME 51's Caps Lock warning in the dialog (#2736). Uses
# keyring_prompter_proof's helpers: run it after that one.
keyring_caps_lock_proof() {
    kc_gate=G-KEYRING-CAPS-LOCK
    kc_text="Caps lock is on"
    kc_on='any(.[]; .showing and .name == "Caps lock is on")'

    # A new password's prompt: off, on and off again.
    kp_start new
    kp_wait '^shown' || fail "$kc_gate" "the new-password fixture never asked ($(cat "$kp_marker"))"
    kp_dialog 1 || fail "$kc_gate" "the new-password dialog did not show"
    a11y_until "$ARTIFACTS/a11y-keyring-caps-off.json" 'any(.[]; .showing and .name == "Confirm Password")' 15 ||
        fail "$kc_gate" "no confirmation entry"
    hidden "$ARTIFACTS/a11y-keyring-caps-off.json" "$kc_text" || fail "$kc_gate" "the warning shows with Caps Lock off"
    kc_off="$(keyring_caps_layout "$ARTIFACTS/a11y-keyring-caps-off.json")"
    xdotool key Caps_Lock
    a11y_until "$ARTIFACTS/a11y-keyring-caps-on.json" "$kc_on" 10 ||
        fail "$kc_gate" "no warning on a new password's prompt with Caps Lock on"
    # The warning eases in over 200 ms.
    sleep 1
    kp_dump caps-on
    scrot "$ARTIFACTS/keyring-caps-lock.png" >/dev/null
    kc_layout="$(keyring_caps_layout "$ARTIFACTS/a11y-keyring-caps-on.json")"
    # Under the 43 px entry, over the button, which moves down to make room.
    keyring_caps_between "$kc_off" "$kc_layout" ||
        fail "$kc_gate" "the warning is not between the entries and the buttons (off: $kc_off; on: $kc_layout)"
    xdotool key Caps_Lock
    a11y_until "$ARTIFACTS/a11y-keyring-caps-off-again.json" "$kc_on | not" 10 ||
        fail "$kc_gate" "the warning stayed after Caps Lock went off"
    sleep 1
    kp_dump caps-off-again
    [ "$(keyring_caps_layout "$ARTIFACTS/a11y-keyring-caps-off-again.json")" = "$kc_off" ] ||
        fail "$kc_gate" "the dialog did not go back to its layout with Caps Lock off"
    keyring_has_gnome_sizes "$ARTIFACTS/a11y-keyring-caps-off-again.json" ||
        fail "$kc_gate" "the dialog does not have GNOME 51's sizes with Caps Lock off"
    xdotool key Escape
    kp_wait '^shown2' || fail "$kc_gate" "Escape did not cancel the new password ($(cat "$kp_marker"))"
    sleep 1
    xdotool key Escape
    kp_wait '^done' || fail "$kc_gate" "the new-password client never got PromptDone ($(cat "$kp_marker"))"
    kp_end new
    kp_dialog 0 || fail "$kc_gate" "the new-password dialog stayed"

    # A confirm prompt never warns. The lock stays on for the next prompt,
    # whose warning shows that it was on here.
    kp_start confirm
    kp_wait '^shown' || fail "$kc_gate" "the confirm fixture never asked ($(cat "$kp_marker"))"
    kp_dialog 1 || fail "$kc_gate" "the confirm dialog did not show"
    sleep 1
    xdotool key Caps_Lock
    sleep 1
    kp_dump caps-confirm
    showing "$ARTIFACTS/a11y-keyring-caps-confirm.json" "Replace keyring?" || fail "$kc_gate" "the confirm message is missing"
    hidden "$ARTIFACTS/a11y-keyring-caps-confirm.json" "$kc_text" || fail "$kc_gate" "a confirm prompt warns of Caps Lock"
    xdotool key Return
    kp_wait '^shown2' || fail "$kc_gate" "the second confirm did not show ($(cat "$kp_marker"))"
    sleep 1
    kp_dump caps-confirm2
    showing "$ARTIFACTS/a11y-keyring-caps-confirm2.json" "Delete keyring?" || fail "$kc_gate" "the second confirm message is missing"
    hidden "$ARTIFACTS/a11y-keyring-caps-confirm2.json" "$kc_text" || fail "$kc_gate" "a confirm prompt opened with Caps Lock on warns of it"
    xdotool key Escape
    kp_wait '^done' || fail "$kc_gate" "the confirm client never got PromptDone"
    kp_end confirm
    kp_dialog 0 || fail "$kc_gate" "the confirm dialog stayed"

    # An unlock prompt that opens with Caps Lock on warns from the start.
    kp_start password
    kp_wait '^shown' || fail "$kc_gate" "the password fixture never asked ($(cat "$kp_marker"))"
    kp_dialog 1 || fail "$kc_gate" "the password dialog did not show"
    a11y_until "$ARTIFACTS/a11y-keyring-caps-unlock.json" "$kc_on" 10 ||
        fail "$kc_gate" "no warning on an unlock prompt that opened with Caps Lock on"
    xdotool key Caps_Lock
    a11y_until "$ARTIFACTS/a11y-keyring-caps-unlock-off.json" "$kc_on | not" 10 ||
        fail "$kc_gate" "the unlock prompt's warning stayed after Caps Lock went off"
    xdotool key Escape
    kp_wait '^done' || fail "$kc_gate" "the password client never got PromptDone ($(cat "$kp_marker"))"
    kp_end password
    kp_dialog 0 || fail "$kc_gate" "the password dialog stayed"
    pass "$kc_gate" "with Caps Lock on, the keyring dialog's unlock and new-password prompts say \"$kc_text\" between the entries and the buttons, also when they open that way; the warning goes away with the lock and leaves GNOME 51's layout; confirm prompts never show it"
}

# keyring_prompter_calls LOG: the calls dbus-monitor saw between a gcr client
# and the prompter, in order: each prompt asked, with its warning, and each
# answer. Passwords cross the bus encrypted only.
keyring_prompter_calls() {
    awk '
        /^(method call|method return|signal|error) / { want = ""; warning = 0 }
        /member=PerformPrompt/ { printf " PerformPrompt"; want = "perform" }
        /member=PromptReady/ { want = "ready" }
        want == "ready" && /^ +string "/ {
            sub(/^ +string "/, ""); sub(/"$/, ""); printf " PromptReady(%s)", $0; want = ""
        }
        warning && /string "/ {
            sub(/.*string "/, ""); sub(/"$/, ""); if ($0 != "") printf "[warning: %s]", $0; warning = 0
        }
        want == "perform" && /string "warning"$/ { warning = 1 }
    ' "$1"
}

# keyring_dialog_says GATE NAME TEXT: the dialog shows TEXT, or GATE fails
# with what it showed instead and what crossed the bus (#3338). Uses
# keyring_prompter_proof's kp_dialog.
keyring_dialog_says() {
    kp_dialog 1 || fail "$1" "the shell showed no dialog ($2)"
    a11y_until "$ARTIFACTS/a11y-keyring-real-$2.json" \
        "any(.[]; .showing and (.name | contains(\"$3\")))" 15 && return 0
    scrot "$ARTIFACTS/keyring-real-$2-failed.png" >/dev/null || true
    kd_shown="$(jq -r '[.[] | select(.showing and .name != "") | .name | @json] | join(", ")' \
        "$ARTIFACTS/a11y-keyring-real-$2.json")" || kd_shown="no accessibility dump"
    fail "$1" "the dialog does not say \"$3\" ($2); it showed: $kd_shown; prompter calls:$(keyring_prompter_calls "$ARTIFACTS/keyring-real-bus.log")"
}

# Uses keyring_prompter_proof's helpers: run it after that one.
keyring_real_clients_proof() {
    # Everything these clients keep; the sockets go in the short runtime path.
    kr_dir="$ARTIFACTS/keyring-real"
    rm -rf "$kr_dir"
    mkdir -p "$kr_dir"
    stdbuf -oL dbus-monitor --session \
        "interface='org.gnome.keyring.internal.Prompter'" \
        "interface='org.gnome.keyring.internal.Prompter.Callback'" \
        >"$ARTIFACTS/keyring-real-bus.log" 2>&1 &
    kr_monitor_pid=$!
    kr_type() {
        xdotool type --delay 30 "$1"
        xdotool key Return
    }
    # kr_exit PID SECONDS: wait for a client; its status, or 124.
    kr_exit() {
        end=$(($(date +%s) + $2))
        while kill -0 "$1" 2>/dev/null; do
            [ "$(date +%s)" -le "$end" ] || return 124
            sleep 0.3
        done
        wait "$1"
    }
    kr_login_locked() {
        gdbus call --session --dest org.freedesktop.secrets \
            --object-path /org/freedesktop/secrets/collection/login \
            --method org.freedesktop.DBus.Properties.Get org.freedesktop.Secret.Collection Locked
    }

    # gnome-keyring: a locked login keyring, read by libsecret's secret-tool.
    kr_gate=G-KEYRING-GNOME-KEYRING
    for kr_tool in gnome-keyring-daemon secret-tool; do
        command -v "$kr_tool" >/dev/null || fail "$kr_gate" "$kr_tool is required"
    done
    printf 'login-pass-1' | gnome-keyring-daemon --unlock --components=secrets \
        --control-directory="$XDG_RUNTIME_DIR/keyring" >"$ARTIFACTS/keyring-daemon.log" 2>&1 ||
        fail "$kr_gate" "gnome-keyring-daemon did not start ($(cat "$ARTIFACTS/keyring-daemon.log"))"
    # A Secret Service call before the daemon owns its name would make the
    # bus activate a second, locked one.
    for _ in $(seq 1 100); do
        gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
            --method org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets | grep -q true && break
        sleep 0.1
    done
    kr_login_locked | grep -q false || fail "$kr_gate" "the login keyring did not start unlocked"
    printf 'stored-secret-1' | timeout 20 secret-tool store --label="Tuna proof" app tuna-keyring-proof ||
        fail "$kr_gate" "secret-tool could not store a secret"
    gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
        --method org.freedesktop.Secret.Service.Lock \
        "[objectpath '/org/freedesktop/secrets/collection/login']" >/dev/null
    kr_login_locked | grep -q true || fail "$kr_gate" "the login keyring did not lock"
    timeout 90 secret-tool lookup app tuna-keyring-proof >"$kr_dir/lookup" 2>"$ARTIFACTS/keyring-lookup.log" &
    kr_pid=$!
    keyring_dialog_says "$kr_gate" unlock "The login keyring did not get unlocked when you logged into your computer"
    scrot "$ARTIFACTS/keyring-real-unlock.png" >/dev/null
    kr_type "wrong-pass"
    keyring_dialog_says "$kr_gate" wrong "The unlock password was incorrect"
    kr_login_locked | grep -q true || fail "$kr_gate" "a wrong password unlocked the keyring"
    [ ! -s "$kr_dir/lookup" ] || fail "$kr_gate" "secret-tool read the secret from a locked keyring"
    kr_type "login-pass-1"
    kr_exit "$kr_pid" 20 || fail "$kr_gate" "secret-tool did not get its secret ($(cat "$ARTIFACTS/keyring-lookup.log"))"
    [ "$(cat "$kr_dir/lookup")" = "stored-secret-1" ] ||
        fail "$kr_gate" "secret-tool read \"$(cat "$kr_dir/lookup")\", not the stored secret"
    kr_login_locked | grep -q false || fail "$kr_gate" "the login keyring is still locked"
    kp_dialog 0 || fail "$kr_gate" "the dialog stayed after the unlock"

    # A new keyring: its password is chosen in the dialog, and opens it again.
    kp_start create
    keyring_dialog_says "$kr_gate" create "Proof keyring"
    showing "$ARTIFACTS/a11y-keyring-real-create.json" "Confirm Password" ||
        fail "$kr_gate" "a new keyring's prompt has no confirmation entry"
    kr_type "new-keyring-pass-1"
    kr_type "new-keyring-pass-1"
    kp_wait '^relocked' || fail "$kr_gate" "gnome-keyring did not create the keyring ($(cat "$kp_marker"))"
    keyring_dialog_says "$kr_gate" reopen "is locked"
    kr_type "new-keyring-pass-1"
    kp_wait '^done' || fail "$kr_gate" "the new keyring did not open with its password ($(cat "$kp_marker"))"
    wait "$kp_pid" || fail "$kr_gate" "the Secret Service client failed ($(tail -3 "$ARTIFACTS/keyring-create.log"))"
    [ -n "$(kp_note created)" ] && [ "$(kp_note unlocked)" = "$(kp_note created)" ] ||
        fail "$kr_gate" "gnome-keyring opened \"$(kp_note unlocked)\", not \"$(kp_note created)\""
    kp_dialog 0 || fail "$kr_gate" "the dialog stayed after the new keyring opened"
    pass "$kr_gate" "real gnome-keyring-daemon asks for a locked login keyring's password in the shell's dialog when secret-tool looks a secret up: a wrong password shows gnome-keyring's warning and leaves it locked, the right one unlocks it and secret-tool reads the secret; a new keyring's password is chosen in the dialog and opens it again"

    # gcr-ssh-agent: signing with a passphrase-protected key.
    kr_gate=G-KEYRING-SSH-AGENT
    kr_agent=/usr/libexec/gcr-ssh-agent
    [ -x "$kr_agent" ] || fail "$kr_gate" "$kr_agent is required (Ubuntu's gcr4)"
    mkdir -p "$kr_dir/home/.ssh" "$XDG_RUNTIME_DIR/gcr"
    chmod 0700 "$kr_dir/home/.ssh" "$XDG_RUNTIME_DIR/gcr"
    ssh-keygen -q -t ed25519 -N "ssh-pass-1" -C tuna-proof -f "$kr_dir/home/.ssh/id_ed25519" ||
        fail "$kr_gate" "ssh-keygen made no key"
    # The signer has the public key only, so the signature is the agent's.
    cp "$kr_dir/home/.ssh/id_ed25519.pub" "$kr_dir/signer.pub"
    echo "signed by the agent" >"$kr_dir/message"
    HOME="$kr_dir/home" "$kr_agent" --base-dir "$XDG_RUNTIME_DIR/gcr" >"$ARTIFACTS/keyring-ssh-agent.log" 2>&1 &
    kr_agent_pid=$!
    for _ in $(seq 1 50); do [ -S "$XDG_RUNTIME_DIR/gcr/ssh" ] && break; sleep 0.1; done
    [ -S "$XDG_RUNTIME_DIR/gcr/ssh" ] || fail "$kr_gate" "gcr-ssh-agent made no socket ($(cat "$ARTIFACTS/keyring-ssh-agent.log"))"
    SSH_AUTH_SOCK="$XDG_RUNTIME_DIR/gcr/ssh" timeout 90 ssh-keygen -Y sign -f "$kr_dir/signer.pub" \
        -n tuna-proof "$kr_dir/message" >"$ARTIFACTS/keyring-ssh-sign.log" 2>&1 </dev/null &
    kr_pid=$!
    keyring_dialog_says "$kr_gate" ssh "Enter password to unlock the private key"
    scrot "$ARTIFACTS/keyring-real-ssh.png" >/dev/null
    [ ! -e "$kr_dir/message.sig" ] || fail "$kr_gate" "the agent signed before the passphrase was typed"
    kr_type "ssh-pass-1"
    kr_exit "$kr_pid" 20 || fail "$kr_gate" "the agent did not sign ($(cat "$ARTIFACTS/keyring-ssh-sign.log" "$ARTIFACTS/keyring-ssh-agent.log"))"
    ssh-keygen -Y check-novalidate -n tuna-proof -s "$kr_dir/message.sig" <"$kr_dir/message" >/dev/null ||
        fail "$kr_gate" "the agent's signature is not valid"
    kp_dialog 0 || fail "$kr_gate" "the dialog stayed after the key was unlocked"
    pass "$kr_gate" "real gcr-ssh-agent asks for a protected SSH key's passphrase in the shell's dialog when ssh-keygen signs through it, and the signature is valid"

    # pinentry-gnome3, spoken to as gpg-agent does (Assuan on stdin).
    kr_gate=G-KEYRING-PINENTRY
    command -v pinentry-gnome3 >/dev/null || fail "$kr_gate" "pinentry-gnome3 is required"
    printf '%s\n' "SETDESC Unlock the proof key" "SETPROMPT Passphrase:" GETPIN BYE |
        timeout 90 pinentry-gnome3 >"$kr_dir/pinentry" 2>"$ARTIFACTS/keyring-pinentry.log" &
    kr_pid=$!
    keyring_dialog_says "$kr_gate" pinentry "Unlock the proof key"
    scrot "$ARTIFACTS/keyring-real-pinentry.png" >/dev/null
    kr_type "pin-pass-1"
    kr_exit "$kr_pid" 20 || fail "$kr_gate" "pinentry-gnome3 did not finish ($(cat "$ARTIFACTS/keyring-pinentry.log"))"
    grep -qx "D pin-pass-1" "$kr_dir/pinentry" ||
        fail "$kr_gate" "pinentry-gnome3 did not return the typed passphrase ($(cat "$kr_dir/pinentry"))"
    kp_dialog 0 || fail "$kr_gate" "the dialog stayed after pinentry-gnome3 had its answer"
    pass "$kr_gate" "real pinentry-gnome3 asks for a passphrase in the shell's dialog, not its curses fallback, and returns what was typed"

    kill "$kr_agent_pid" "$kr_monitor_pid" 2>/dev/null || true
    wait "$kr_agent_pid" "$kr_monitor_pid" 2>/dev/null || true
    "$ROOT/scripts/lib/tuna-proof-session" --stop gnome-keyring-daemon ssh-agent ||
        fail G-KEYRING-GNOME-KEYRING "gnome-keyring-daemon or ssh-agent did not stop"
}
