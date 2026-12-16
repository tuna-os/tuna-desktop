#!/bin/sh
# Sourced by tuna-gtk-shell-proof for its focused --clipboard-only run
# (#1556, docs/design/clipboard-history.md). Requires that harness's
# private bus, GTK shell and helpers (pass, fail, cstate, showing, hidden,
# $PY, $ROOT, $ARTIFACTS, $LOG, $SOCKET_NAME).
#
#   G-CLIPBOARD-OFF        with org.tuna.shell.clipboard at its default
#                          (off: GNOME 51 has no clipboard history) a
#                          GTK copy shows no clipboard indicator and
#                          Super+Shift+V opens nothing.
#   G-CLIPBOARD-HISTORY    with it on, three GTK copies show the indicator;
#                          Super+Shift+V opens the history with the newest
#                          as Current Clipboard and the others listed;
#                          typing filters to one row; Enter makes it the
#                          clipboard, which a GTK client then pastes.
#   G-CLIPBOARD-SENSITIVE  a copy offering the concealed-content hint is
#                          kept masked, as GNOME's mockup draws it: the
#                          current row and its history row read as a
#                          hidden password and no accessible name holds
#                          its text until "Show password" is pressed;
#                          closing the history hides it again, and
#                          neither the nested log nor a closed popover
#                          ever holds it.
#   G-CLIPBOARD-DBUS       org.tuna.Shell.ClipboardHistory1 exposes
#                          versioned metadata, enforces caller identity
#                          and the once-per-app Allow/Deny prompt,
#                          withholds concealed items, serves List/Get/
#                          Delete/Clear, lets Paste focus-wait and send
#                          Ctrl+V or Ctrl+Shift+V, and refuses every
#                          call while locked (Locked with a grant,
#                          NotAllowed and no prompt without one).

CLIP_REQUESTS="$ARTIFACTS/clipboard-requests.json"
CLIP_GENERATION=0
CLIP_SECRET="tuna-secret-hunter2"

# clip_request JSON-FIELDS: send one request and wait for its ack. The
# next generation follows the client's last ack, not a counter here:
# clip_paste runs in a command substitution, and a subshell's increment
# is lost, so the next copy reused its generation and the client skipped
# it as already handled (the first copy after a paste never happened).
clip_request() {
    CLIP_GENERATION=$(($(cat "$CLIP_REQUESTS.ack" 2>/dev/null || echo 0) + 1))
    printf '{"generation": %d, %s}\n' "$CLIP_GENERATION" "$1" >"$CLIP_REQUESTS.tmp"
    mv "$CLIP_REQUESTS.tmp" "$CLIP_REQUESTS"
    clip_end=$(($(date +%s) + 10))
    until [ "$(cat "$CLIP_REQUESTS.ack" 2>/dev/null)" = "$CLIP_GENERATION" ]; do
        [ "$(date +%s)" -le "$clip_end" ] || return 1
        sleep 0.2
    done
}

# clip_copy TEXT [concealed]: the client copies TEXT; the compositor has
# read it a moment later.
clip_copy() {
    concealed=false
    [ "${2:-}" = concealed ] && concealed=true
    clip_request "\"copy\": \"$1\", \"concealed\": $concealed" || return 1
    sleep 1
}

# clip_paste: what the client pastes now.
clip_paste() {
    rm -f "$CLIP_REQUESTS.paste"
    clip_request '"paste": true' || return 1
    cat "$CLIP_REQUESTS.paste"
}

clip_read_entry() {
    rm -f "$CLIP_REQUESTS.entry"
    clip_request '"read_entry": true' || return 1
    cat "$CLIP_REQUESTS.entry"
}

clip_read_chord() {
    rm -f "$CLIP_REQUESTS.chord"
    clip_request '"read_chord": true' || return 1
    cat "$CLIP_REQUESTS.chord"
}

# Run a command inside a minimal bubblewrap Flatpak sandbox carrying INFO as
# /.flatpak-info so sandbox_identity identifies it by [Application] name=.
clip_sandbox() {
    clip_info="$1"
    shift
    set -- --proc /proc --dev-bind /dev /dev --ro-bind-data 3 /.flatpak-info "$@"
    for clip_dir in /*; do
        case "$clip_dir" in /proc | /dev | /lost+found) continue ;; esac
        [ -d "$clip_dir" ] && set -- --dev-bind "$clip_dir" "$clip_dir" "$@"
    done
    set -- --die-with-parent --tmpfs / "$@"
    if bwrap --ro-bind / / true 2>/dev/null; then
        bwrap "$@" 3<"$clip_info"
    elif command -v aa-exec >/dev/null && aa-exec -p flatpak -- bwrap --ro-bind / / true 2>/dev/null; then
        aa-exec -p flatpak -- bwrap "$@" 3<"$clip_info"
    else
        return 125
    fi
}

clip_dump() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-clipboard-$1.json" 20 >/dev/null 2>&1 ||
        fail "$2" "accessibility dump failed ($1)"
}

# clip_row FILE TEXT: a showing clipboard row ("Kind, copied HH:MM, TEXT").
clip_row() {
    jq -e --arg t ", $2" 'any(.[]; .showing and (.name | type == "string") and (.name | test("^(Text|URL), copied ")) and (.name | endswith($t)))' "$1" >/dev/null
}

# clip_rows FILE TEXT: how many showing rows end with TEXT.
clip_rows() {
    jq --arg t ", $2" '[.[] | select(.showing and (.name | type == "string") and (.name | test("^(Text|URL), copied ")) and (.name | endswith($t)))] | length' "$1"
}

# clip_current FILE TEXT: TEXT is shown in the current-clipboard area, the
# nodes between the "Current Clipboard" heading and its "Clear clipboard"
# button. The current row is a plain box, which AT-SPI exports unnamed, so
# only its label can be read.
clip_current() {
    jq -e --arg t "$2" '[.[] | select(.showing)] as $n | ($n | map(.name) | index("Current Clipboard")) as $a | ($n | map(.name) | index("Clear clipboard")) as $b | $a != null and $b != null and $b > $a and any($n[$a:$b][]; .name == $t)' "$1" >/dev/null
}

clip_log() {
    clip_end=$(($(date +%s) + ${2:-10}))
    until grep -qF "$1" "$LOG"; do
        [ "$(date +%s)" -le "$clip_end" ] || return 1
        sleep 0.2
    done
}

clipboard_history_proof() {
    env WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-clipboard-client.py" "$CLIP_REQUESTS" \
        >>"$ARTIFACTS/clipboard-client.log" 2>&1 &
    CLIP_PID=$!
    cstate '.focused_app_id == "tuna-clipboard-client"' "clipboard client mapped and focused" 20 ||
        fail G-CLIPBOARD-OFF "the clipboard client did not map with focus"

    # G-CLIPBOARD-OFF: GNOME 51's default.
    [ "$(gsettings get org.tuna.shell.clipboard enabled)" = false ] ||
        fail G-CLIPBOARD-OFF "org.tuna.shell.clipboard enabled is not off by default"
    clip_copy "tuna clipboard off" || fail G-CLIPBOARD-OFF "the client never copied"
    xdotool key super+shift+v
    sleep 1.5
    clip_dump off G-CLIPBOARD-OFF
    showing "$ARTIFACTS/a11y-clipboard-off.json" "Clipboard" &&
        fail G-CLIPBOARD-OFF "the clipboard indicator shows with the history off"
    showing "$ARTIFACTS/a11y-clipboard-off.json" "Search clipboard history" &&
        fail G-CLIPBOARD-OFF "Super+Shift+V opened the history with it off"
    [ "$(clip_paste)" = "tuna clipboard off" ] ||
        fail G-CLIPBOARD-OFF "the clipboard itself stopped working"
    pass G-CLIPBOARD-OFF "with org.tuna.shell.clipboard off (GNOME 51 has no clipboard history) a copy shows no indicator and Super+Shift+V opens nothing"

    # G-CLIPBOARD-HISTORY
    gsettings set org.tuna.shell.clipboard enabled true
    clip_log "clipboard history on" 10 ||
        fail G-CLIPBOARD-HISTORY "the compositor never turned the history on"
    sleep 1
    for word in alpha beta gamma; do
        clip_copy "tuna clipboard $word" || fail G-CLIPBOARD-HISTORY "the client never copied $word"
    done
    clip_dump indicator G-CLIPBOARD-HISTORY
    showing "$ARTIFACTS/a11y-clipboard-indicator.json" "Clipboard" ||
        fail G-CLIPBOARD-HISTORY "no clipboard indicator with the history on and text copied"
    xdotool key super+shift+v
    sleep 1.5
    clip_dump open G-CLIPBOARD-HISTORY
    scrot "$ARTIFACTS/clipboard-history.png" >/dev/null 2>&1 || true
    showing "$ARTIFACTS/a11y-clipboard-open.json" "Search clipboard history" ||
        fail G-CLIPBOARD-HISTORY "Super+Shift+V did not open the history"
    for word in alpha beta gamma; do
        clip_row "$ARTIFACTS/a11y-clipboard-open.json" "tuna clipboard $word" ||
            fail G-CLIPBOARD-HISTORY "no row for \"tuna clipboard $word\""
    done
    # gamma is both the current clipboard and the newest history row.
    clip_current "$ARTIFACTS/a11y-clipboard-open.json" "tuna clipboard gamma" ||
        fail G-CLIPBOARD-HISTORY "the newest copy is not the current clipboard"
    [ "$(clip_rows "$ARTIFACTS/a11y-clipboard-open.json" "tuna clipboard gamma")" -ge 1 ] ||
        fail G-CLIPBOARD-HISTORY "the newest copy is not in the history list"
    xdotool type --delay 60 "alpha"
    sleep 1
    clip_dump search G-CLIPBOARD-HISTORY
    clip_row "$ARTIFACTS/a11y-clipboard-search.json" "tuna clipboard alpha" ||
        fail G-CLIPBOARD-HISTORY "the search hid its match"
    [ "$(clip_rows "$ARTIFACTS/a11y-clipboard-search.json" "tuna clipboard beta")" = 0 ] ||
        fail G-CLIPBOARD-HISTORY "the search kept a row that does not match"
    xdotool key Return
    clip_log "is the clipboard" 10 ||
        fail G-CLIPBOARD-HISTORY "Enter did not make the match the clipboard"
    sleep 1.5
    clip_dump closed G-CLIPBOARD-HISTORY
    hidden "$ARTIFACTS/a11y-clipboard-closed.json" "Search clipboard history" ||
        fail G-CLIPBOARD-HISTORY "the history stayed open after a pick"
    pasted="$(clip_paste)"
    [ "$pasted" = "tuna clipboard alpha" ] ||
        fail G-CLIPBOARD-HISTORY "a GTK client pasted \"$pasted\", not the picked \"tuna clipboard alpha\""
    pass G-CLIPBOARD-HISTORY "with the history on, three GTK copies show the indicator; Super+Shift+V lists them newest first, the search narrows them, and Enter makes the pick the clipboard a GTK client pastes"

    # G-CLIPBOARD-SENSITIVE
    clip_copy "$CLIP_SECRET" concealed || fail G-CLIPBOARD-SENSITIVE "the client never copied the secret"
    xdotool key super+shift+v
    sleep 1.5
    clip_dump sensitive G-CLIPBOARD-SENSITIVE
    jq -e --arg s "$CLIP_SECRET" 'any(.[]; (.name | type == "string") and (.name | contains($s))) | not' \
        "$ARTIFACTS/a11y-clipboard-sensitive.json" >/dev/null ||
        fail G-CLIPBOARD-SENSITIVE "the concealed text shows in the shell"
    # The history row names itself; the current row (an unnamed box to AT-SPI)
    # shows its masked label between the heading and the Clear button.
    [ "$(jq '[.[] | select(.showing and (.name | type == "string") and (.name | test("^Password, copied .*, hidden$")))] | length' \
        "$ARTIFACTS/a11y-clipboard-sensitive.json")" -ge 1 ] &&
        clip_current "$ARTIFACTS/a11y-clipboard-sensitive.json" "••••••••" ||
        fail G-CLIPBOARD-SENSITIVE "the current clipboard and its history row are not shown as a hidden password"
    # The eye button asks for the text once.
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-clipboard-reveal-press.json" 20 \
        --press "Show password" >/dev/null 2>&1 ||
        fail G-CLIPBOARD-SENSITIVE "no \"Show password\" button to press"
    sleep 1.5
    clip_dump revealed G-CLIPBOARD-SENSITIVE
    jq -e --arg s ", $CLIP_SECRET" 'any(.[]; .showing and (.name | type == "string") and (.name | test("^Password, copied ")) and (.name | endswith($s)))' \
        "$ARTIFACTS/a11y-clipboard-revealed.json" >/dev/null ||
        fail G-CLIPBOARD-SENSITIVE "\"Show password\" did not show the text"
    xdotool key Escape
    sleep 1
    xdotool key super+shift+v
    sleep 1.5
    clip_dump hidden-again G-CLIPBOARD-SENSITIVE
    jq -e --arg s "$CLIP_SECRET" 'any(.[]; (.name | type == "string") and (.name | contains($s))) | not' \
        "$ARTIFACTS/a11y-clipboard-hidden-again.json" >/dev/null ||
        fail G-CLIPBOARD-SENSITIVE "the text stayed shown after the history closed"
    grep -qF "$CLIP_SECRET" "$LOG" &&
        fail G-CLIPBOARD-SENSITIVE "the nested log holds the concealed text"
    xdotool key Escape
    sleep 1
    [ "$(clip_paste)" = "$CLIP_SECRET" ] ||
        fail G-CLIPBOARD-SENSITIVE "the concealed copy no longer pastes"
    pass G-CLIPBOARD-SENSITIVE "a copy offering the concealed-content hint pastes as before and is kept masked: shown only after \"Show password\", hidden again once the history closes, never in the log"

    # G-CLIPBOARD-DBUS: org.tuna.Shell.ClipboardHistory1 (#1651).
    clip_dbus_client="$ROOT/scripts/lib/tuna-clipboard-dbus-client.py"
    # In the history from G-CLIPBOARD-HISTORY, and not the clipboard now.
    CLIP_DBUS_TEXT="tuna clipboard beta"
    clip_props="$("$PY" "$clip_dbus_client" props 2>&1)" ||
        fail G-CLIPBOARD-DBUS "GetAll on ClipboardHistory1 failed: $clip_props"
    printf '%s\n' "$clip_props" | jq -e '.Version == 1 and .Enabled == true and .MaxItemSize == 1048576 and .MaxItems > 0' >/dev/null ||
        fail G-CLIPBOARD-DBUS "unexpected ClipboardHistory1 properties: $clip_props"

    if ! grep -Eq '/app-[^/]+\.scope' /proc/self/cgroup 2>/dev/null; then
        clip_anon="$("$PY" "$clip_dbus_client" list 0 10 2>&1 || true)"
        printf '%s\n' "$clip_anon" | jq -e '.error == "org.tuna.Shell.ClipboardHistory.Error.NotAllowed"' >/dev/null ||
            fail G-CLIPBOARD-DBUS "unidentified caller was not refused with NotAllowed: $clip_anon"
    fi

    clip_app="org.tuna.ClipboardDbusProof"
    clip_info="$ARTIFACTS/clipboard-dbus-flatpak-info"
    printf '[Application]\nname=%s\n' "$clip_app" >"$clip_info"

    clip_status=0
    clip_first="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" list 0 10 2>&1)" || clip_status=$?
    [ "$clip_status" -ne 125 ] || fail G-CLIPBOARD-DBUS "bubblewrap cannot create a sandbox here"
    [ "$clip_status" -ne 0 ] &&
        printf '%s\n' "$clip_first" | jq -e '.error == "org.tuna.Shell.ClipboardHistory.Error.NotAllowed"' >/dev/null ||
        fail G-CLIPBOARD-DBUS "first sandboxed List did not return NotAllowed: $clip_first"

    clip_question="$(printf 'Allow \342\200\234%s\342\200\235 to see and paste your clipboard history?' "$clip_app")"
    clip_end=$(($(date +%s) + 15))
    until clip_dump dbus-consent G-CLIPBOARD-DBUS &&
        showing "$ARTIFACTS/a11y-clipboard-dbus-consent.json" "$clip_question"; do
        [ "$(date +%s)" -le "$clip_end" ] ||
            fail G-CLIPBOARD-DBUS "consent dialog did not show: $clip_question"
        sleep 0.3
    done
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-clipboard-dbus-allow.json" 20 \
        --press "Allow" >/dev/null 2>&1 ||
        fail G-CLIPBOARD-DBUS "no Allow button in consent dialog"

    clip_end=$(($(date +%s) + 10))
    until gsettings get org.tuna.shell.launcher clipboard-history-allowed-clients | grep -qF "$clip_app"; do
        [ "$(date +%s)" -le "$clip_end" ] ||
            fail G-CLIPBOARD-DBUS "Allow did not persist $clip_app in clipboard-history-allowed-clients"
        sleep 0.2
    done
    sleep 0.3

    clip_list="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" list 0 20 2>&1)" ||
        fail G-CLIPBOARD-DBUS "allowed List failed: $clip_list"
    printf '%s\n' "$clip_list" | jq -e --arg s "$CLIP_SECRET" --arg t "$CLIP_DBUS_TEXT" \
        'any(.items[]; .preview == $t) and (any(.items[]; .preview | contains($s)) | not)' >/dev/null ||
        fail G-CLIPBOARD-DBUS "List missing $CLIP_DBUS_TEXT or exposed concealed secret: $clip_list"

    clip_id="$(printf '%s\n' "$clip_list" | jq -r --arg t "$CLIP_DBUS_TEXT" '[.items[] | select(.preview == $t)][0].id')"
    clip_got="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" get "$clip_id" "text/plain;charset=utf-8" 2>&1)" ||
        fail G-CLIPBOARD-DBUS "Get($clip_id) failed: $clip_got"
    printf '%s\n' "$clip_got" | jq -e --arg t "$CLIP_DBUS_TEXT" '.text == $t' >/dev/null ||
        fail G-CLIPBOARD-DBUS "Get($clip_id) returned wrong payload: $clip_got"

    clip_missing="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" get 999999 "text/plain;charset=utf-8" 2>&1 || true)"
    printf '%s\n' "$clip_missing" | jq -e '.error == "org.tuna.Shell.ClipboardHistory.Error.NotFound"' >/dev/null ||
        fail G-CLIPBOARD-DBUS "missing entry did not fail with NotFound: $clip_missing"

    clip_request '"clear_entry": true' || fail G-CLIPBOARD-DBUS "could not clear client entry"
    clip_request '"clear_chord": true' || fail G-CLIPBOARD-DBUS "could not clear client chord"
    clip_paste_out="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" paste "$clip_id" 2>&1)" ||
        fail G-CLIPBOARD-DBUS "Paste($clip_id, []) failed: $clip_paste_out"
    clip_end=$(($(date +%s) + 10))
    until [ "$(clip_read_entry)" = "$CLIP_DBUS_TEXT" ] && [ "$(clip_read_chord)" = "ctrl+v" ]; do
        [ "$(date +%s)" -le "$clip_end" ] ||
            fail G-CLIPBOARD-DBUS "Paste did not deliver Ctrl+V text (entry=$(clip_read_entry) chord=$(clip_read_chord))"
        sleep 0.2
    done

    clip_request '"clear_entry": true' || fail G-CLIPBOARD-DBUS "could not clear client entry before shift paste"
    clip_request '"clear_chord": true' || fail G-CLIPBOARD-DBUS "could not clear client chord before shift paste"
    clip_paste_out="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" paste "$clip_id" tuna-clipboard-client 2>&1)" ||
        fail G-CLIPBOARD-DBUS "Paste($clip_id, [tuna-clipboard-client]) failed: $clip_paste_out"
    clip_end=$(($(date +%s) + 10))
    until [ "$(clip_read_chord)" = "ctrl+shift+v" ]; do
        [ "$(date +%s)" -le "$clip_end" ] ||
            fail G-CLIPBOARD-DBUS "Paste with shift_app_ids did not deliver Ctrl+Shift+V (chord=$(clip_read_chord))"
        sleep 0.2
    done

    clip_del="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" delete "$clip_id" 2>&1)" ||
        fail G-CLIPBOARD-DBUS "Delete($clip_id) failed: $clip_del"
    clip_after_del="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" list 0 20 2>&1)" ||
        fail G-CLIPBOARD-DBUS "List after Delete failed: $clip_after_del"
    printf '%s\n' "$clip_after_del" | jq -e --argjson id "$clip_id" 'any(.items[]; .id == $id) | not' >/dev/null ||
        fail G-CLIPBOARD-DBUS "deleted item $clip_id still appeared in List"

    # Clear empties every entry the client can see.
    clip_cleared="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" clear 2>&1)" ||
        fail G-CLIPBOARD-DBUS "Clear() failed: $clip_cleared"
    clip_after_clear="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" list 0 20 2>&1)" ||
        fail G-CLIPBOARD-DBUS "List after Clear failed: $clip_after_clear"
    printf '%s\n' "$clip_after_clear" | jq -e '.items | length == 0' >/dev/null ||
        fail G-CLIPBOARD-DBUS "List after Clear was not empty: $clip_after_clear"

    # Locked: the granted app gets Locked from every method, an app with
    # no grant gets NotAllowed and is not prompted, then or after unlock.
    [ -n "$PAM_ON" ] || fail G-CLIPBOARD-DBUS "pam_wrapper is required to unlock after the locked check"
    clip_other="org.tuna.ClipboardDbusOther"
    clip_other_info="$ARTIFACTS/clipboard-dbus-other-flatpak-info"
    printf '[Application]\nname=%s\n' "$clip_other" >"$clip_other_info"
    clip_other_question="$(printf 'Allow \342\200\234%s\342\200\235 to see and paste your clipboard history?' "$clip_other")"
    xdotool key super+l
    cstate '.locked' "clipboard D-Bus locked" 10 || fail G-CLIPBOARD-DBUS "Super+L did not lock"
    for clip_call in "list 0 10" "get $clip_id text/plain;charset=utf-8" "clear"; do
        # shellcheck disable=SC2086 # the method and its arguments
        clip_locked="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" $clip_call 2>&1 || true)"
        printf '%s\n' "$clip_locked" | jq -e '.error == "org.tuna.Shell.ClipboardHistory.Error.Locked"' >/dev/null ||
            fail G-CLIPBOARD-DBUS "granted ${clip_call%% *} while locked did not fail with Locked: $clip_locked"
    done
    clip_locked="$(clip_sandbox "$clip_other_info" "$PY" "$clip_dbus_client" list 0 10 2>&1 || true)"
    printf '%s\n' "$clip_locked" | jq -e '.error == "org.tuna.Shell.ClipboardHistory.Error.NotAllowed"' >/dev/null ||
        fail G-CLIPBOARD-DBUS "an app without a grant was not refused while locked: $clip_locked"
    sleep 1
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1
    sleep 1
    xdotool type --delay 30 "$UNLOCK_PASSWORD"
    xdotool key Return
    cstate '(.locked | not)' "clipboard D-Bus unlocked" 15 || fail G-CLIPBOARD-DBUS "the password did not unlock"
    sleep 1
    clip_dump dbus-locked-no-prompt G-CLIPBOARD-DBUS
    hidden "$ARTIFACTS/a11y-clipboard-dbus-locked-no-prompt.json" "$clip_other_question" ||
        fail G-CLIPBOARD-DBUS "a call made while locked opened the consent dialog"

    gsettings reset org.tuna.shell.launcher clipboard-history-allowed-clients
    sleep 0.3
    clip_reask="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" list 0 10 2>&1 || true)"
    printf '%s\n' "$clip_reask" | jq -e '.error == "org.tuna.Shell.ClipboardHistory.Error.NotAllowed"' >/dev/null ||
        fail G-CLIPBOARD-DBUS "revoked caller was not refused with NotAllowed: $clip_reask"
    clip_end=$(($(date +%s) + 15))
    until clip_dump dbus-deny-prompt G-CLIPBOARD-DBUS &&
        showing "$ARTIFACTS/a11y-clipboard-dbus-deny-prompt.json" "$clip_question"; do
        [ "$(date +%s)" -le "$clip_end" ] ||
            fail G-CLIPBOARD-DBUS "revoked caller did not re-open consent dialog"
        sleep 0.3
    done
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-clipboard-dbus-deny.json" 20 \
        --press "Deny" >/dev/null 2>&1 ||
        fail G-CLIPBOARD-DBUS "no Deny button in consent dialog"

    clip_end=$(($(date +%s) + 10))
    until gsettings get org.tuna.shell.launcher clipboard-history-denied-clients | grep -qF "$clip_app"; do
        [ "$(date +%s)" -le "$clip_end" ] ||
            fail G-CLIPBOARD-DBUS "Deny did not persist $clip_app in clipboard-history-denied-clients"
        sleep 0.2
    done
    sleep 0.3
    clip_denied="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" list 0 10 2>&1 || true)"
    printf '%s\n' "$clip_denied" | jq -e '.error == "org.tuna.Shell.ClipboardHistory.Error.NotAllowed"' >/dev/null ||
        fail G-CLIPBOARD-DBUS "denied caller was not refused with NotAllowed: $clip_denied"
    sleep 0.5
    clip_dump dbus-no-reprompt G-CLIPBOARD-DBUS
    hidden "$ARTIFACTS/a11y-clipboard-dbus-no-reprompt.json" "$clip_question" ||
        fail G-CLIPBOARD-DBUS "denied caller re-opened consent dialog"

    pass G-CLIPBOARD-DBUS "org.tuna.Shell.ClipboardHistory1 serves properties, enforces caller identity and the Allow/Deny grant, hides concealed items, serves List/Get/Delete/Clear, delivers Paste as Ctrl+V or Ctrl+Shift+V, and refuses every call while locked without prompting"

    gsettings reset org.tuna.shell.launcher clipboard-history-allowed-clients
    gsettings reset org.tuna.shell.launcher clipboard-history-denied-clients
    gsettings reset org.tuna.shell.clipboard enabled
    kill "$CLIP_PID" 2>/dev/null || true
    wait "$CLIP_PID" 2>/dev/null || true
}
