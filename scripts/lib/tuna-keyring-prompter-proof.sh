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
    pass G-KEYRING-PROMPTER "a gcr client's password, new-password (with a confirmation that must match) and confirm prompts show GNOME's dialog over a dimmed screen with the client's message, labels, warning and choice; Continue, Escape and StopPrompting answer them; Escape closes the dialog of a client that went quiet; the password reaches the client through the sx-aes-1 exchange"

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
