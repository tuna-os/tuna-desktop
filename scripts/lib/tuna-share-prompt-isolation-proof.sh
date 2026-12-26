# Sourced by tuna-gtk-shell-proof: the --share-prompt-isolation-only slice,
# ADR 0020's condition 2 on a real Confirm dialog in the nested shell
# (P-EX-CLOUDDRIVE, #3175).
#   G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION  an accessibility client behind
#               xdg-dbus-proxy with Flatpak's rules cannot find or press the
#               confirming button, and XTEST input from an X client of the
#               session does not answer or close the dialog
# The caller is accepted by the unchanged check (share_prompt/caller.rs): a
# copy of the shell runs from a directory of its own, beside a root-owned copy
# of the Python interpreter named tuna-clouddrive, which runs the cloud drive
# stand-in. The bus must report ProcessFD (dbus-daemon 1.15.8 or later).
# Not shown here: that host input confirms. Whether a nested compositor's
# event times do depends on the host, so an unanswered click proves little;
# XTEST Escape, which no delay holds back, is the probe.

SP_DIR=""
SP_PROXY_PID=""
SP_XEV_PID=""

# Before the shell starts.
share_prompt_isolation_install() {
    local gate=G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION
    SP_DIR="$(mktemp -d /tmp/tuna-share-prompt.XXXXXX)"
    chmod 755 "$SP_DIR"
    cp "${TUNA_PROOF_SHELL_BIN:-${TUNA_PROOF_BIN_DIR:-$ROOT/target/debug}/tuna-shell-gtk}" \
        "$SP_DIR/tuna-shell-gtk" || fail "$gate" "could not copy the shell"
    set -- install -o root -g root -m 755 "$(readlink -f "$PY")" "$SP_DIR/tuna-clouddrive"
    [ "$(id -u)" = 0 ] || set -- sudo -n "$@"
    "$@" ||
        fail "$gate" "could not install the root-owned stand-in (needs root or sudo)"
    export TUNA_PROOF_SHELL_BIN="$SP_DIR/tuna-shell-gtk"
}

# How many replies the stand-in's Confirm has had.
sp_answers() {
    grep -c " answer Confirm " "$CD_LOG" || true
}

# sp_ask FOUND.json: the stand-in calls Confirm, and the dialog it opens is
# recorded in FOUND.json. Without the proxy it is there to be found.
sp_ask() {
    local gate=G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION before
    before="$(sp_answers)"
    gdbus call --session --dest org.tuna.CloudDrive --object-path /org/tuna/CloudDrive \
        --method org.tuna.Proof.Fixture.AskConfirm >/dev/null ||
        fail "$gate" "the stand-in could not call Confirm"
    for _ in $(seq 1 20); do
        "$PY" "$ROOT/scripts/lib/tuna-share-prompt-a11y.py" find "$AT_SPI_BUS_ADDRESS" "$1" \
            2>"$ARTIFACTS/share-prompt-find.log" && break
        [ "$(sp_answers)" = "$before" ] ||
            fail "$gate" "Confirm was answered with no dialog: $(grep ' answer Confirm ' "$CD_LOG")"
        sleep 0.5
    done
    [ -s "$1" ] ||
        fail "$gate" "no Confirm dialog on the accessibility bus: $(tail -1 "$ARTIFACTS/share-prompt-find.log")"
}

# sp_points FOUND.json COMPOSITOR-STATE.json: the screen points "X,Y" of Share
# and of Cancel. GTK's AT-SPI origins depend on its version (4.22 leaves out
# the ancestors' padding) but its sizes are right and the card is centred on
# the layer surface, so place the buttons by size against its edges, as
# close_dialog_button does.
sp_points() {
    jq -er --slurpfile found "$1" '
        (.layers[] | select(.namespace == "tuna-share-prompt") | .rect) as $layer
        | $found[0] as $f | $f.card.bounds as $card
        | [$f.share.bounds, $f.cancel.bounds] as $row
        | ([$row[] | .[0]] | min) as $left
        | (($card[2] - ([$row[] | .[0] + .[2]] | max) + $left) / 2) as $pad
        | $row[]
        | "\($layer[0] + ($layer[2] - $card[2]) / 2 + $pad + .[0] - $left + .[2] / 2 | floor),\($layer[1] + ($layer[3] + $card[3]) / 2 - $pad - .[3] / 2 | floor)"
        ' "$2"
}

# sp_open WHAT: the dialog is still up and Confirm unanswered.
sp_open() {
    local gate=G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION
    sleep 1
    [ "$(sp_answers)" = 0 ] ||
        fail "$gate" "$1 answered Confirm: $(grep ' answer Confirm ' "$CD_LOG")"
    "$PY" "$ROOT/scripts/lib/tuna-share-prompt-a11y.py" find "$AT_SPI_BUS_ADDRESS" \
        "$ARTIFACTS/share-prompt-still-open.json" ||
        fail "$gate" "$1 closed the dialog"
}

# sp_xev_key KEYSYM: xev logged a press of it that no client sent with SendEvent.
sp_xev_key() {
    awk '/ event, serial /{press = /^KeyPress/ && /synthetic NO/} press && /keysym/' \
        "$ARTIFACTS/share-prompt-xev.log" | grep -Fq "(keysym $1)"
}

# sp_xev_click X Y: likewise a button press at those root coordinates.
sp_xev_click() {
    awk '/ event, serial /{press = /^ButtonPress/ && /synthetic NO/} press && /root:/' \
        "$ARTIFACTS/share-prompt-xev.log" | grep -Fq "root:($1,$2)"
}

share_prompt_isolation_gate() {
    local gate=G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION tool x11 window asked key point points cancel
    local found="$ARTIFACTS/share-prompt-found.json"
    local a11y="$ROOT/scripts/lib/tuna-share-prompt-a11y.py"
    local registry=org.a11y.atspi.Registry
    local controller="/org/a11y/atspi/registry/deviceeventcontroller"
    for tool in xdg-dbus-proxy xev stdbuf; do
        command -v "$tool" >/dev/null || fail "$gate" "$tool is required but missing"
    done

    CD_LOG="$ARTIFACTS/clouddrive-isolation-calls"
    : >"$CD_LOG"
    "$SP_DIR/tuna-clouddrive" "$ROOT/scripts/lib/tuna-clouddrive-stub.py" "$CD_LOG" \
        >"$ARTIFACTS/clouddrive-isolation-stub.log" 2>&1 &
    CD_STUB_PID=$!
    for _ in $(seq 1 40); do
        grep -q ready "$ARTIFACTS/clouddrive-isolation-stub.log" 2>/dev/null && break
        kill -0 "$CD_STUB_PID" 2>/dev/null || break
        sleep 0.25
    done
    grep -q ready "$ARTIFACTS/clouddrive-isolation-stub.log" ||
        fail "$gate" "the cloud drive stand-in did not start"

    # An X11 window of the session, mapped before the dialog, to show where
    # XTEST input goes.
    cstate '.x11_display != null' "xwayland" 30 || fail "$gate" "XWayland never came up"
    x11="$(jq -r '.x11_display' "$CSTATE")"
    DISPLAY="$x11" stdbuf -oL xev -geometry 1200x700 -name "Tuna XTEST Probe" \
        >"$ARTIFACTS/share-prompt-xev.log" 2>&1 &
    SP_XEV_PID=$!
    window=""
    for _ in $(seq 1 60); do
        for tool in $(DISPLAY="$x11" xdotool search --name '^Tuna XTEST Probe$' 2>/dev/null); do
            jq -e "any(.windows[]; .x11_window_id == $tool)" "$CSTATE" >/dev/null && window="$tool"
        done
        [ -n "$window" ] && break
        sleep 0.5
    done
    [ -n "$window" ] || fail "$gate" "the X11 probe window never mapped"

    asked=$(date +%s)
    # The positive control: without the proxy the dialog is there to be found.
    sp_ask "$found"
    scrot -o "$ARTIFACTS/share-prompt-isolation.png" >/dev/null
    # Past the confirming button's delay.
    sleep 2

    # The accessibility bus proxy of Flatpak 1.16.1,
    # common/flatpak-run-dbus.c, flatpak_run_add_a11y_dbus_args.
    xdg-dbus-proxy "$AT_SPI_BUS_ADDRESS" "$SP_DIR/a11y-proxy" --filter --sloppy-names \
        "--broadcast=$registry.EventListenerRegistered=@/org/a11y/atspi/registry" \
        "--broadcast=$registry.EventListenerDeregistered=@/org/a11y/atspi/registry" \
        "--call=$registry=org.a11y.atspi.Socket.Embed@/org/a11y/atspi/accessible/root" \
        "--call=$registry=org.a11y.atspi.Socket.Unembed@/org/a11y/atspi/accessible/root" \
        "--call=$registry=$registry.GetRegisteredEvents@/org/a11y/atspi/registry" \
        "--call=$registry=org.a11y.atspi.DeviceEventController.GetKeystrokeListeners@$controller" \
        "--call=$registry=org.a11y.atspi.DeviceEventController.GetDeviceEventListeners@$controller" \
        "--call=$registry=org.a11y.atspi.DeviceEventController.NotifyListenersSync@$controller" \
        "--call=$registry=org.a11y.atspi.DeviceEventController.NotifyListenersAsync@$controller" \
        >"$ARTIFACTS/share-prompt-proxy.log" 2>&1 &
    SP_PROXY_PID=$!
    for _ in $(seq 1 40); do [ -S "$SP_DIR/a11y-proxy" ] && break; sleep 0.25; done
    [ -S "$SP_DIR/a11y-proxy" ] || fail "$gate" "xdg-dbus-proxy did not start"
    "$PY" "$a11y" denied "unix:path=$SP_DIR/a11y-proxy" "$found" ||
        fail "$gate" "a client behind Flatpak's accessibility proxy reached past its rules"
    sp_open "the proxied client"
    # Unproxied assistive technology can emit clicked, which is not a yes.
    "$PY" "$a11y" press "$AT_SPI_BUS_ADDRESS" "$found" >"$ARTIFACTS/share-prompt-press.log" ||
        fail "$gate" "could not invoke the Share button's action without the proxy"
    sp_open "invoking Share's accessible action"

    # XTEST from an X client of the session: as the focus stands, then with
    # the X focus on the probe window, which shows that the events arrive.
    DISPLAY="$x11" xdotool key Escape
    sp_open "XTEST Escape"
    DISPLAY="$x11" timeout 5 xdotool windowfocus "$window" ||
        fail "$gate" "could not give the X11 probe the X input focus"
    sleep 0.5
    for key in Escape Return space; do
        DISPLAY="$x11" xdotool key "$key"
        sp_open "XTEST $key"
    done
    sp_xev_key '0xff1b, Escape' && sp_xev_key '0xff0d, Return' && sp_xev_key '0x20, space' ||
        fail "$gate" "XTEST keys did not reach the X11 window, so they prove nothing"
    points="$(sp_points "$found" "$CSTATE")" || fail "$gate" "could not place the dialog's buttons"
    for point in $points; do
        DISPLAY="$x11" xdotool mousemove "${point%,*}" "${point#*,}" click 1
        sp_open "an XTEST click at $point"
        sp_xev_click "${point%,*}" "${point#*,}" ||
            fail "$gate" "the XTEST click at $point did not reach the X11 window"
    done

    # The control for Escape: from host input it answers no, well before the
    # dialog's two minutes could.
    [ $(($(date +%s) - asked)) -lt 90 ] || fail "$gate" "the probes took too long to tell Escape from the timeout"
    xdotool key Escape
    for _ in $(seq 1 20); do [ "$(sp_answers)" != 0 ] && break; sleep 0.25; done
    grep -q " answer Confirm false$" "$CD_LOG" ||
        fail "$gate" "Escape from host input did not answer no: '$(grep ' answer Confirm ' "$CD_LOG")'"

    # The control for the clicks: a second dialog, past the 10 s pause, has
    # its buttons at the same points, and a host click on Cancel's answers no.
    sleep 11
    sp_ask "$ARTIFACTS/share-prompt-found-again.json"
    sleep 1
    [ "$(sp_points "$ARTIFACTS/share-prompt-found-again.json" "$CSTATE")" = "$points" ] ||
        fail "$gate" "the second dialog's buttons are not where the first's were"
    cancel="$(printf '%s\n' "$points" | tail -1)"
    xdotool mousemove --window "$WID" "${cancel%,*}" "${cancel#*,}" click 1
    for _ in $(seq 1 20); do [ "$(sp_answers)" = 2 ] && break; sleep 0.25; done
    [ "$(grep -c " answer Confirm false$" "$CD_LOG")" = 2 ] ||
        fail "$gate" "a host click at Cancel's point $cancel did not answer no, so the XTEST clicks prove nothing"

    kill "$SP_PROXY_PID" "$SP_XEV_PID" 2>/dev/null || true
    wait "$SP_PROXY_PID" "$SP_XEV_PID" 2>/dev/null || true
    SP_PROXY_PID=""
    SP_XEV_PID=""
    cd_stop
    pass "$gate" "(nested session, stand-in service beside a copy of the shell) Confirm from an accepted caller shows its dialog; through xdg-dbus-proxy with Flatpak 1.16.1's accessibility rules a client cannot list applications, walk any bus name, synthesise a key or invoke Share even given its bus name and path, while without the proxy the buttons are found; XTEST Escape, Return, space and clicks on both buttons from an X client of the session reach an X11 window and leave the dialog open and unanswered; Escape from host input answers no, and on a second dialog a host click at the point XTEST clicked on Cancel answers no. Not shown: that any host input confirms"
}
