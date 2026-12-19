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
#   G-CLIPBOARD-EDIT       the Edit button on Current Clipboard opens
#                          the Edit sub-view with the full text and
#                          auto-saves edits back to the clipboard.
#   G-CLIPBOARD-IMAGE      copied images appear with a thumbnail, match
#                          search by "Picture", and paste back after
#                          activation.
#   G-CLIPBOARD-LOCK       Super+Shift+V does nothing on the lock
#                          screen, copies while locked are ignored, and
#                          sensitive entries are dropped on lock.
#   G-CLIPBOARD-CLEAR      Clear All empties History while keeping the
#                          current clipboard, and Clear clipboard hides
#                          the indicator and leaves nothing to paste.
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

# clip_copy_image: the client copies a 37x23 RGBA texture.
clip_copy_image() {
    clip_request '"copy_image": true' || return 1
    sleep 1
}

# clip_paste: what the client pastes now.
clip_paste() {
    rm -f "$CLIP_REQUESTS.paste"
    clip_request '"paste": true' || return 1
    cat "$CLIP_REQUESTS.paste"
}

# clip_paste_image: dimensions ("WxH" or "<none>") of the image pasted now.
clip_paste_image() {
    rm -f "$CLIP_REQUESTS.paste"
    clip_request '"paste_image": true' || return 1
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

# clip_expect_locked METHOD [ARGS...]: the granted proof app's call fails
# with Locked (G-CLIPBOARD-DBUS; needs $clip_info and $clip_dbus_client).
clip_expect_locked() {
    clip_locked="$(clip_sandbox "$clip_info" "$PY" "$clip_dbus_client" "$@" 2>&1 || true)"
    printf '%s\n' "$clip_locked" | jq -e '.error == "org.tuna.Shell.ClipboardHistory.Error.Locked"' >/dev/null ||
        fail G-CLIPBOARD-DBUS "granted $1 while locked did not fail with Locked: $clip_locked"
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
    tuna_gsettings_set org.tuna.shell.clipboard enabled true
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
    clip_log "clipboard indicator flash" 5 ||
        fail G-CLIPBOARD-HISTORY "the clipboard indicator never flashed on copy"
    pass G-CLIPBOARD-HISTORY "with the history on, three GTK copies show and flash the indicator; Super+Shift+V lists them newest first, the search narrows them, and Enter makes the pick the clipboard a GTK client pastes"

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

    # G-CLIPBOARD-EDIT
    clip_copy "editable clip" || fail G-CLIPBOARD-EDIT "the client never copied editable text"
    xdotool key super+shift+v
    sleep 1.5
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-clipboard-edit-press.json" 20 \
        --press "Edit" >/dev/null 2>&1 ||
        fail G-CLIPBOARD-EDIT "no \"Edit\" button on Current Clipboard"
    sleep 1
    clip_dump edit G-CLIPBOARD-EDIT
    scrot "$ARTIFACTS/clipboard-edit.png" >/dev/null 2>&1 || true
    showing "$ARTIFACTS/a11y-clipboard-edit.json" "Edit Clipboard" ||
        fail G-CLIPBOARD-EDIT "Edit did not open the Edit Clipboard sub-view"
    showing "$ARTIFACTS/a11y-clipboard-edit.json" "Back" ||
        fail G-CLIPBOARD-EDIT "Edit sub-view lacks a Back button"
    xdotool type --delay 40 " updated"
    clip_end=$(($(date +%s) + 10))
    until grep -qE 'clipboard history entry [0-9]+ edited' "$LOG"; do
        [ "$(date +%s)" -le "$clip_end" ] || fail G-CLIPBOARD-EDIT "debounced Edit never reached the compositor"
        sleep 0.2
    done
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-clipboard-back-press.json" 20 \
        --press "Back" >/dev/null 2>&1 ||
        fail G-CLIPBOARD-EDIT "could not press Back from Edit"
    sleep 1
    clip_dump back G-CLIPBOARD-EDIT
    clip_current "$ARTIFACTS/a11y-clipboard-back.json" "editable clip updated" ||
        fail G-CLIPBOARD-EDIT "Current Clipboard did not update to the edited text"
    xdotool key Escape
    sleep 1
    pasted="$(clip_paste)"
    [ "$pasted" = "editable clip updated" ] ||
        fail G-CLIPBOARD-EDIT "a GTK client pasted \"$pasted\", not \"editable clip updated\""
    pass G-CLIPBOARD-EDIT "Edit opens the Edit sub-view with the full text, auto-saves after typing, updates Current Clipboard, and serves the edited text to a pasting GTK client"

    # G-CLIPBOARD-IMAGE
    clip_copy_image || fail G-CLIPBOARD-IMAGE "the client never copied an image"
    xdotool key super+shift+v
    sleep 1.5
    clip_dump image-current G-CLIPBOARD-IMAGE
    scrot "$ARTIFACTS/clipboard-image.png" >/dev/null 2>&1 || true
    clip_current "$ARTIFACTS/a11y-clipboard-image-current.json" "Picture" ||
        fail G-CLIPBOARD-IMAGE "the copied image is not shown in Current Clipboard"
    showing "$ARTIFACTS/a11y-clipboard-image-current.json" "Thumbnail" ||
        fail G-CLIPBOARD-IMAGE "no thumbnail shown for the copied image"
    xdotool key Escape
    sleep 1
    clip_copy "after image" || fail G-CLIPBOARD-IMAGE "the client never copied text after the image"
    xdotool key super+shift+v
    sleep 1.5
    xdotool type --delay 60 "Picture"
    sleep 1
    clip_dump image-search G-CLIPBOARD-IMAGE
    jq -e 'any(.[]; .showing and (.name | type == "string") and (.name | test("^Picture, copied ")))' \
        "$ARTIFACTS/a11y-clipboard-image-search.json" >/dev/null ||
        fail G-CLIPBOARD-IMAGE "searching \"Picture\" did not keep the image row"
    xdotool key Return
    sleep 1.5
    pasted_img="$(clip_paste_image)"
    [ "$pasted_img" = "37x23" ] ||
        fail G-CLIPBOARD-IMAGE "activating the image row pasted \"$pasted_img\", not \"37x23\""
    pass G-CLIPBOARD-IMAGE "a copied image shows a thumbnail, matches search by \"Picture\", and pastes back at 37x23 after activation"

    # G-CLIPBOARD-LOCK
    [ -n "$PAM_ON" ] || fail G-CLIPBOARD-LOCK "pam_wrapper is required to unlock"
    clip_copy "$CLIP_SECRET" concealed || fail G-CLIPBOARD-LOCK "the client never copied the secret before lock"
    clip_copy "tuna before lock" || fail G-CLIPBOARD-LOCK "the client never copied text before lock"
    xdotool key super+l
    cstate '.locked' "locked with clipboard history on" 10 ||
        fail G-CLIPBOARD-LOCK "Super+L did not lock"
    sleep 1
    xdotool key super+shift+v
    sleep 1.5
    clip_dump locked G-CLIPBOARD-LOCK
    hidden "$ARTIFACTS/a11y-clipboard-locked.json" "Search clipboard history" ||
        fail G-CLIPBOARD-LOCK "Super+Shift+V opened the history on the lock screen"
    clip_copy "tuna while locked" || fail G-CLIPBOARD-LOCK "locked copy helper failed"
    clip_first=${UNLOCK_PASSWORD%"${UNLOCK_PASSWORD#?}"}
    xdotool type --delay 30 "$clip_first"
    sleep 0.3
    xdotool type --delay 30 "${UNLOCK_PASSWORD#?}"
    xdotool key Return
    cstate '(.locked | not)' "unlocked after clipboard lock check" 15 ||
        fail G-CLIPBOARD-LOCK "could not unlock after lock check"
    cstate '.focused_app_id == "tuna-clipboard-client"' "clipboard client regained focus" 10 ||
        fail G-CLIPBOARD-LOCK "clipboard client did not regain focus after unlock"
    xdotool key super+shift+v
    sleep 1.5
    clip_dump unlocked G-CLIPBOARD-LOCK
    [ "$(clip_rows "$ARTIFACTS/a11y-clipboard-unlocked.json" "tuna while locked")" = 0 ] ||
        fail G-CLIPBOARD-LOCK "a copy attempted while locked was recorded"
    clip_row "$ARTIFACTS/a11y-clipboard-unlocked.json" "tuna before lock" ||
        fail G-CLIPBOARD-LOCK "ordinary history entries did not survive lock"
    [ "$(jq '[.[] | select(.showing and (.name | type == "string") and (.name | test("^Password, copied .*, hidden$")))] | length' \
        "$ARTIFACTS/a11y-clipboard-unlocked.json")" = 0 ] ||
        fail G-CLIPBOARD-LOCK "sensitive entries were not dropped on lock"
    xdotool key Escape
    sleep 1
    pass G-CLIPBOARD-LOCK "Super+Shift+V is ignored on the lock screen, copies while locked are not recorded, ordinary entries survive lock, and sensitive entries are dropped on lock"

    # G-CLIPBOARD-CLEAR
    xdotool key super+shift+v
    sleep 1.5
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-clipboard-clear-all-press.json" 20 \
        --press "Clear All" >/dev/null 2>&1 ||
        fail G-CLIPBOARD-CLEAR "no \"Clear All\" button to press"
    sleep 1
    clip_dump after-clear-all G-CLIPBOARD-CLEAR
    showing "$ARTIFACTS/a11y-clipboard-after-clear-all.json" "Nothing copied yet" ||
        fail G-CLIPBOARD-CLEAR "Clear All did not empty the history list"
    clip_current "$ARTIFACTS/a11y-clipboard-after-clear-all.json" "tuna before lock" ||
        fail G-CLIPBOARD-CLEAR "Clear All dropped the current clipboard"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-clipboard-clear-current-press.json" 20 \
        --press "Clear clipboard" >/dev/null 2>&1 ||
        fail G-CLIPBOARD-CLEAR "no \"Clear clipboard\" button to press"
    sleep 1
    clip_dump after-clear-current G-CLIPBOARD-CLEAR
    showing "$ARTIFACTS/a11y-clipboard-after-clear-current.json" "The clipboard is empty" ||
        fail G-CLIPBOARD-CLEAR "Clear clipboard did not empty the current row"
    xdotool key Escape
    sleep 1
    clip_dump cleared-closed G-CLIPBOARD-CLEAR
    hidden "$ARTIFACTS/a11y-clipboard-cleared-closed.json" "Clipboard" ||
        fail G-CLIPBOARD-CLEAR "the clipboard indicator stayed visible after clearing the clipboard"
    [ "$(clip_paste)" = "<none>" ] ||
        fail G-CLIPBOARD-CLEAR "pasting after Clear clipboard still returned content"
    pass G-CLIPBOARD-CLEAR "Clear All empties History while keeping the current clipboard, and Clear clipboard hides the indicator and leaves nothing to paste"

    # G-CLIPBOARD-DBUS: org.tuna.Shell.ClipboardHistory1 (#1651).
    clip_dbus_client="$ROOT/scripts/lib/tuna-clipboard-dbus-client.py"
    # G-CLIPBOARD-CLEAR emptied the history: refill it with an image (the
    # shell's history keeps it; D-Bus serves text and URLs only), a
    # concealed copy (never served) and the text to read back, which is
    # not the clipboard now.
    CLIP_DBUS_TEXT="tuna clipboard beta"
    clip_copy_image || fail G-CLIPBOARD-DBUS "the client never copied an image"
    clip_copy "$CLIP_SECRET" concealed || fail G-CLIPBOARD-DBUS "the client never copied the secret"
    clip_copy "$CLIP_DBUS_TEXT" || fail G-CLIPBOARD-DBUS "the client never copied $CLIP_DBUS_TEXT"
    clip_copy "tuna clipboard current" || fail G-CLIPBOARD-DBUS "the client never copied the current text"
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
        'any(.items[]; .preview == $t) and (any(.items[]; .preview | contains($s)) | not)
         and all(.items[]; .kind == "text" or .kind == "url") and (.items | length) == 2' >/dev/null ||
        fail G-CLIPBOARD-DBUS "List missing $CLIP_DBUS_TEXT, or it served the concealed secret or the image: $clip_list"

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
    clip_expect_locked list 0 10
    clip_expect_locked get "$clip_id" "text/plain;charset=utf-8"
    clip_expect_locked clear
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

    tuna_gsettings_reset org.tuna.shell.launcher clipboard-history-allowed-clients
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

    tuna_gsettings_reset org.tuna.shell.launcher clipboard-history-allowed-clients
    tuna_gsettings_reset org.tuna.shell.launcher clipboard-history-denied-clients
    tuna_gsettings_reset org.tuna.shell.clipboard enabled
    kill "$CLIP_PID" 2>/dev/null || true
    wait "$CLIP_PID" 2>/dev/null || true
}
