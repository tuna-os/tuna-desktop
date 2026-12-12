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

    gsettings reset org.tuna.shell.clipboard enabled
    kill "$CLIP_PID" 2>/dev/null || true
    wait "$CLIP_PID" 2>/dev/null || true
}
