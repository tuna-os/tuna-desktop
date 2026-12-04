#!/bin/sh
# Sourced by tuna-gtk-shell-proof: its focused --clipboard-only run and the
# full run, which the installed-package journey executes against the
# installed image (#1207, parity row P-SY-11). Requires that harness's
# private bus, GTK shell and helpers (pass, fail, cstate, $PY, $ROOT,
# $ARTIFACTS, $SOCKET_NAME).
#
#   G-CLIPBOARD-PERSIST  GNOME 51 keeps a copy after the app that made it
#                        quits (mutter meta-clipboard-manager.c). A real
#                        libadwaita app copies through Gdk.Clipboard and
#                        goes away (killed for text, a clean window close
#                        for an image); a second, unrelated GTK app then
#                        pastes the text and the image through its own
#                        Gdk.Clipboard. A paste from a third app after the
#                        copy is replaced by a new owner shows only the new
#                        contents.

CB_TEXT="tuna clipboard survives its owner"
CB_REQUESTS="$ARTIFACTS/clipboard-requests-"
CB_GENERATION=0

# cb_window NAME APP_ID: a real GTK window that takes clipboard requests
# from "$CB_REQUESTS$NAME.json"; sets CB_LAST_PID.
cb_window() {
    rm -f "$CB_REQUESTS$1.json" "$CB_REQUESTS$1.json.ack"
    WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_APP_ID="$2" TUNA_TEST_REQUESTS="$CB_REQUESTS$1.json" \
        "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "$1" >>"$ARTIFACTS/clipboard-apps.log" 2>&1 &
    CB_LAST_PID=$!
    cstate ".focused_app_id == \"$2\"" "$1 mapped and focused" 20 ||
        fail G-CLIPBOARD-PERSIST "$1 did not map with focus"
}

# cb_request NAME REQUEST [OUT [VALUE]]: one request, acknowledged once the
# app has made the clipboard call.
cb_request() {
    CB_GENERATION=$((CB_GENERATION + 1))
    jq -n --argjson g "$CB_GENERATION" --arg r "$2" --arg o "${3:-}" --arg v "${4:-}" \
        '{generation: $g, request: $r, out: $o, value: $v}' >"$CB_REQUESTS$1.json.tmp"
    mv "$CB_REQUESTS$1.json.tmp" "$CB_REQUESTS$1.json"
    cb_end=$(($(date +%s) + 10))
    until [ "$(cat "$CB_REQUESTS$1.json.ack" 2>/dev/null)" = "$CB_GENERATION" ]; do
        [ "$(date +%s)" -le "$cb_end" ] || fail G-CLIPBOARD-PERSIST "$1 never handled $2"
        sleep 0.2
    done
}

# cb_paste NAME KIND EXPECTED LABEL: an unrelated app pastes KIND (text or
# image) and must read EXPECTED. Clipboard focus follows keyboard focus (as
# in mutter), so each paste runs in a freshly mapped, focused window, which
# is closed afterwards.
cb_paste() {
    CB_READS=$((${CB_READS:-0} + 1))
    cb_reader="$1$CB_READS"
    cb_window "$cb_reader" tuna-clipboard-reader
    cb_reader_pid=$CB_LAST_PID
    cb_out="$ARTIFACTS/clipboard-$cb_reader-$2.out"
    rm -f "$cb_out"
    cb_request "$cb_reader" "paste-$2" "$cb_out"
    cb_end=$(($(date +%s) + 10))
    until [ -s "$cb_out" ]; do
        [ "$(date +%s)" -le "$cb_end" ] || fail G-CLIPBOARD-PERSIST "$1 never finished pasting $2 ($4)"
        sleep 0.2
    done
    cb_got=$(cat "$cb_out")
    kill "$cb_reader_pid" 2>/dev/null || true
    wait "$cb_reader_pid" 2>/dev/null || true
    [ "$cb_got" = "$3" ] ||
        fail G-CLIPBOARD-PERSIST "$4: $1 pasted \"$cb_got\", wanted \"$3\""
}

# cb_key: a real key press into the focused window, so the
# copy that follows carries a fresh input serial as it does for a user.
cb_key() {
    xdotool key shift
    sleep 0.3
}

clipboard_proof() {
    # Text: copy in one app, kill it, paste in another.
    cb_window Writer tuna-clipboard-writer
    CB_WRITER_PID=$CB_LAST_PID
    cb_key
    cb_request Writer copy-text "" "$CB_TEXT"
    cb_paste Reader text "text:$CB_TEXT" "owner alive"
    kill "$CB_WRITER_PID"
    wait "$CB_WRITER_PID" 2>/dev/null || true
    cstate "[.windows[] | select(.app_id == \"tuna-clipboard-writer\")] | length == 0" \
        "the copying app is gone" 10 ||
        fail G-CLIPBOARD-PERSIST "the copying app's window stayed after it was killed"
    cb_paste Reader text "text:$CB_TEXT" "after the owner was killed"

    # Image: copy, quit by closing the window, paste.
    cb_window Painter tuna-clipboard-painter
    CB_PAINTER_PID=$CB_LAST_PID
    cb_key
    cb_request Painter copy-image
    cb_paste Reader image "image:37x23" "owner alive"
    cb_request Painter quit
    wait "$CB_PAINTER_PID" 2>/dev/null || true
    cstate "[.windows[] | select(.app_id == \"tuna-clipboard-painter\")] | length == 0" \
        "the copying app closed" 10 ||
        fail G-CLIPBOARD-PERSIST "the copying app's window stayed after it closed"
    cb_paste Reader image "image:37x23" "after the owner closed"

    # A new owner replaces the retained copy.
    cb_window Second tuna-clipboard-second
    CB_SECOND_PID=$CB_LAST_PID
    cb_key
    cb_request Second copy-text "" "second owner"
    cb_paste Reader text "text:second owner" "new owner replaces the retained copy"
    kill "$CB_SECOND_PID"
    wait "$CB_SECOND_PID" 2>/dev/null || true

    pass G-CLIPBOARD-PERSIST "a real GTK app's copied text and image stay pasteable in another app after it is killed or closes, and a new owner replaces them"
}
