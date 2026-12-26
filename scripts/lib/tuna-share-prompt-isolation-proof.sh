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
#
# Then, with the shell restarted:
#   G-CLOUDDRIVE-SHARE-PROMPT-SERVICE  the built tuna-clouddrive, a root-owned
#               copy beside the copy of the shell, asks the real prompter for
#               each kind of share change of a file on a stand-in server
#               (crates/clouddrive/examples/share-prompt-server.rs), and a no
#               reaches its caller as Declined. Both executable checks apply
#               to these two unchanged; a stand-in named tuna-compositor
#               (tuna-share-identity-stub.py) declares the shell's connection.
#               Nothing confirms here (see above), so nothing is sent.
#
# tuna-share-prompt-drm-proof sources it too, for the service's helpers: it
# names its own gate in SP_GATE and replaces sp_shot. It drives its keyboard
# through fd 7, which the service and the calls must not inherit.

SP_DIR=""
SP_PROXY_PID=""
SP_XEV_PID=""
SP_SERVICE_PID=""
SP_IDENTITY_PID=""
SP_SERVER_PID=""
# The shell's deliberate restarts, for G-SHELL-STABLE.
SP_SHELL_RESTARTS=0

# sp_install_root SOURCE NAME: a root-owned copy in the slice's directory.
sp_install_root() {
    set -- install -o root -g root -m 755 "$1" "$SP_DIR/$2"
    [ "$(id -u)" = 0 ] || set -- sudo -n "$@"
    "$@"
}

# Before the shell starts.
share_prompt_isolation_install() {
    local gate=G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION
    SP_DIR="$(mktemp -d /tmp/tuna-share-prompt.XXXXXX)"
    chmod 755 "$SP_DIR"
    # The service of the second gate, and its drive.
    if [ -z "${TUNA_PROOF_BIN_DIR:-}" ]; then
        cargo build --quiet --manifest-path "$ROOT/Cargo.toml" -p tuna-clouddrive \
            --bin tuna-clouddrive --example share-prompt-server ||
            fail "$gate" "could not build the cloud drive service"
    fi
    # Root's, as the service requires of the shell it asks.
    sp_install_root "${TUNA_PROOF_SHELL_BIN:-${TUNA_PROOF_BIN_DIR:-$ROOT/target/debug}/tuna-shell-gtk}" \
        tuna-shell-gtk || fail "$gate" "could not install the root-owned shell (needs root or sudo)"
    sp_install_root "$(readlink -f "$PY")" tuna-clouddrive ||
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

# sp_probe GATE: an X11 window of the session, mapped before a dialog, to show
# where XTEST input goes. Sets SP_X11 and SP_WINDOW.
sp_probe() {
    local gate="$1" tool
    # An X11 window of the session, mapped before the dialog, to show where
    # XTEST input goes.
    cstate '.x11_display != null' "xwayland" 30 || fail "$gate" "XWayland never came up"
    SP_X11="$(jq -r '.x11_display' "$CSTATE")"
    DISPLAY="$SP_X11" stdbuf -oL xev -geometry 1200x700 -name "Tuna XTEST Probe" \
        >"$ARTIFACTS/share-prompt-xev.log" 2>&1 &
    SP_XEV_PID=$!
    SP_WINDOW=""
    for _ in $(seq 1 60); do
        for tool in $(DISPLAY="$SP_X11" xdotool search --name '^Tuna XTEST Probe$' 2>/dev/null); do
            jq -e "any(.windows[]; .x11_window_id == $tool)" "$CSTATE" >/dev/null && SP_WINDOW="$tool"
        done
        [ -n "$SP_WINDOW" ] && break
        sleep 0.5
    done
    [ -n "$SP_WINDOW" ] || fail "$gate" "the X11 probe window never mapped"
}

share_prompt_isolation_gate() {
    local gate=G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION tool asked key point points cancel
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

    sp_probe "$gate"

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
    DISPLAY="$SP_X11" xdotool key Escape
    sp_open "XTEST Escape"
    DISPLAY="$SP_X11" timeout 5 xdotool windowfocus "$SP_WINDOW" ||
        fail "$gate" "could not give the X11 probe the X input focus"
    sleep 0.5
    for key in Escape Return space; do
        DISPLAY="$SP_X11" xdotool key "$key"
        sp_open "XTEST $key"
    done
    sp_xev_key '0xff1b, Escape' && sp_xev_key '0xff0d, Return' && sp_xev_key '0x20, space' ||
        fail "$gate" "XTEST keys did not reach the X11 window, so they prove nothing"
    points="$(sp_points "$found" "$CSTATE")" || fail "$gate" "could not place the dialog's buttons"
    for point in $points; do
        DISPLAY="$SP_X11" xdotool mousemove "${point%,*}" "${point#*,}" click 1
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

# sp_prompter: the connection that owns the prompter's name, or nothing.
sp_prompter() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner org.tuna.Shell.SharePrompter 2>/dev/null || true
}

# A new shell process has no dialog, and none of the pauses.
sp_restart_shell() {
    local gate=G-CLOUDDRIVE-SHARE-PROMPT-SERVICE old owner now
    old="$(a11y_shell_pid)" || fail "$gate" "expected exactly one owned shell"
    owner="$(sp_prompter)"
    kill -KILL "$old"
    SP_SHELL_RESTARTS=$((SP_SHELL_RESTARTS + 1))
    for _ in $(seq 1 100); do
        now="$(sp_prompter)"
        [ -n "$now" ] && [ "$now" != "$owner" ] && break
        sleep 0.2
    done
    [ -n "$now" ] && [ "$now" != "$owner" ] || fail "$gate" "the restarted shell has no prompter"
    # For it to learn that the session is unlocked and active.
    sleep 3
}

# sp_shot FILE: the screen, of this nested session.
sp_shot() {
    scrot -o "$1" >/dev/null
}

# sp_service_call MEMBER ARG...
sp_service_call() {
    local member="$1"
    shift
    gdbus call --session --timeout 150 --dest org.tuna.CloudDrive \
        --object-path /org/tuna/CloudDrive --method "org.tuna.CloudDrive1.$member" "$@"
}

sp_service_stop() {
    [ -n "$SP_SERVICE_PID" ] || return 0
    kill "$SP_SERVICE_PID" 2>/dev/null || true
    wait "$SP_SERVICE_PID" 2>/dev/null || true
    SP_SERVICE_PID=""
}

# A new service process, which has none of the pauses, once its drive has
# synced plan.odt.
sp_service_start() {
    local gate="${SP_GATE:-G-CLOUDDRIVE-SHARE-PROMPT-SERVICE}" state=""
    sp_service_stop
    HOME="$SP_DIR/home" XDG_STATE_HOME="$SP_DIR/home/state" XDG_DATA_HOME="$SP_DIR/home/data" \
        "$SP_DIR/tuna-clouddrive" >>"$ARTIFACTS/share-prompt-service.log" 2>&1 7>&- &
    SP_SERVICE_PID=$!
    for _ in $(seq 1 100); do
        state="$(sp_service_call GetState "$SP_DIR/home/Nextcloud/plan.odt" 2>/dev/null || true)"
        case "$state" in *"'synced'"*|*"'online-only'"*) return 0 ;; esac
        kill -0 "$SP_SERVICE_PID" 2>/dev/null || break
        sleep 0.2
    done
    fail "$gate" "the service did not sync plan.odt: '$state' $(tail -3 "$ARTIFACTS/share-prompt-service.log")"
}

# sp_request NAME CONFIRM TEXTS MEMBER ARG...: restarts the service and calls
# MEMBER about plan.odt, which must open a dialog with the confirming button
# CONFIRM and a label for each line of TEXTS. Records it in
# share-prompt-service-NAME.json, the reply in SP_REPLY.
sp_request() {
    local gate="${SP_GATE:-G-CLOUDDRIVE-SHARE-PROMPT-SERVICE}" name="$1" confirm="$2" texts="$3" member="$4"
    local found="$ARTIFACTS/share-prompt-service-$1.json" text
    shift 4
    sp_service_start
    SP_REPLY="$ARTIFACTS/share-prompt-service-$name.reply"
    : >"$SP_REPLY"
    sp_service_call "$member" "$SP_DIR/home/Nextcloud/plan.odt" "$@" >"$SP_REPLY" 2>&1 7>&- &
    SP_CALL_PID=$!
    rm -f "$found"
    for _ in $(seq 1 30); do
        "$PY" "$ROOT/scripts/lib/tuna-share-prompt-a11y.py" find "$AT_SPI_BUS_ADDRESS" \
            "$found" "$confirm" 2>"$ARTIFACTS/share-prompt-find.log" && break
        kill -0 "$SP_CALL_PID" 2>/dev/null ||
            fail "$gate" "$member ($name) was answered with no dialog: $(cat "$SP_REPLY")"
        sleep 0.5
    done
    [ -s "$found" ] ||
        fail "$gate" "no dialog for $member ($name): $(tail -1 "$ARTIFACTS/share-prompt-find.log")"
    sp_shot "$ARTIFACTS/share-prompt-service-$name.png"
    while IFS= read -r text; do
        jq -e --arg text "$text" 'any(.texts[]; . == $text)' "$found" >/dev/null ||
            fail "$gate" "the dialog of $member ($name) does not show '$text': $(jq -c .texts "$found")"
    done <<TEXTS
$texts
TEXTS
}

# sp_unanswered WHAT: the caller still waits.
sp_unanswered() {
    sleep 1
    kill -0 "$SP_CALL_PID" 2>/dev/null ||
        fail "${SP_GATE:-G-CLOUDDRIVE-SHARE-PROMPT-SERVICE}" "$1 answered the request: $(cat "$SP_REPLY")"
}

# sp_declined WHAT: the caller got Declined.
sp_declined() {
    local gate="${SP_GATE:-G-CLOUDDRIVE-SHARE-PROMPT-SERVICE}"
    for _ in $(seq 1 40); do kill -0 "$SP_CALL_PID" 2>/dev/null || break; sleep 0.25; done
    ! kill -0 "$SP_CALL_PID" 2>/dev/null || fail "$gate" "$1 did not answer the request"
    wait "$SP_CALL_PID" 2>/dev/null || true
    grep -Fq 'org.tuna.CloudDrive.Error.Declined' "$SP_REPLY" ||
        fail "$gate" "$1 did not give the caller Declined: $(cat "$SP_REPLY")"
}

# sp_changes_are FILE SEEN LINE...: the lines of FILE after its first SEEN are
# exactly these, in this order, and no others. FILE is the changes of the
# server (share-prompt-server.rs): one "METHOD TARGET BODY" per change. A file
# that does not exist yet has none.
sp_changes_are() {
    local file="$1" seen="$2" new
    shift 2
    new="$(tail -n +"$((seen + 1))" "$file" 2>/dev/null || true)"
    [ "$new" = "$(printf '%s\n' "$@")" ]
}

# sp_button NAME share|cancel: the screen point "X,Y" of that button.
sp_button() {
    local points
    points="$(sp_points "$ARTIFACTS/share-prompt-service-$1.json" "$CSTATE")" ||
        fail G-CLOUDDRIVE-SHARE-PROMPT-SERVICE "could not place the dialog's buttons"
    if [ "$2" = share ]; then printf '%s\n' "$points" | head -1; else printf '%s\n' "$points" | tail -1; fi
}

# Host input: a click on Cancel.
sp_cancel() {
    local point
    point="$(sp_button "$1" cancel)"
    xdotool mousemove --window "$WID" "${point%,*}" "${point#*,}" click 1
    sp_declined "a click on Cancel ($1)"
}

share_prompt_service_gate() {
    local gate=G-CLOUDDRIVE-SHARE-PROMPT-SERVICE point key log
    log="$ARTIFACTS/share-prompt-server-requests.log"
    mkdir -p "$SP_DIR/home"
    sp_install_root "$(readlink -f "$PY")" tuna-compositor &&
        sp_install_root "${TUNA_PROOF_BIN_DIR:-$ROOT/target/debug}/tuna-clouddrive" tuna-clouddrive ||
        fail "$gate" "could not install the root-owned service and compositor (needs root or sudo)"
    : >"$log"
    : >"$log.changes"
    : >"$ARTIFACTS/share-prompt-service.log"
    "${TUNA_PROOF_BIN_DIR:-$ROOT/target/debug}/examples/share-prompt-server" "$log" \
        >"$ARTIFACTS/share-prompt-server.log" 2>&1 &
    SP_SERVER_PID=$!
    "$SP_DIR/tuna-compositor" "$ROOT/scripts/lib/tuna-share-identity-stub.py" \
        >"$ARTIFACTS/share-prompt-identity.log" 2>&1 &
    SP_IDENTITY_PID=$!
    for _ in $(seq 1 40); do
        grep -q ready "$ARTIFACTS/share-prompt-server.log" &&
            grep -q ready "$ARTIFACTS/share-prompt-identity.log" && break
        sleep 0.25
    done
    grep -q ready "$ARTIFACTS/share-prompt-server.log" &&
        grep -q ready "$ARTIFACTS/share-prompt-identity.log" ||
        fail "$gate" "the stand-ins did not start"
    sp_probe "$gate"

    # The shell pauses for 10 minutes after 3 dialogs in a row without a yes,
    # and the first gate has had two.
    sp_restart_shell
    sp_request person Share 'plan.odt
Sam Person
sam7
can view' \
        RequestShare person sam7 view
    xdotool key Escape
    sp_declined "Escape"

    # Past the shell's pause after a dialog.
    sleep 11
    sp_request link Share 'plan.odt
Anyone with the link
can view' \
        RequestShare public-link "''" view
    sp_cancel link

    sleep 11
    sp_request change "Change Access" 'plan.odt
Sam Person
s3cret-id
Alice
alice-id
can view
can edit' \
        RequestShareChange "'7'" edit
    # Past the confirming button's delay: XTEST from an X client of the
    # session, with the X focus on its own window, and on the button.
    sleep 2
    DISPLAY="$SP_X11" timeout 5 xdotool windowfocus "$SP_WINDOW" ||
        fail "$gate" "could not give the X11 probe the X input focus"
    for key in Return space; do
        DISPLAY="$SP_X11" xdotool key "$key"
        sp_unanswered "XTEST $key"
    done
    sp_xev_key '0xff0d, Return' && sp_xev_key '0x20, space' ||
        fail "$gate" "XTEST keys did not reach the X11 window, so they prove nothing"
    point="$(sp_button change share)"
    DISPLAY="$SP_X11" xdotool mousemove "${point%,*}" "${point#*,}" click 1
    sp_unanswered "an XTEST click at $point"
    sp_xev_click "${point%,*}" "${point#*,}" ||
        fail "$gate" "the XTEST click at $point did not reach the X11 window"
    xdotool key Escape
    sp_declined "Escape"

    # The third dialog of this shell without a yes.
    sp_restart_shell
    sp_request removal "Remove Access" 'plan.odt
Anyone with the link
for 8
Alice
alice-id
This share ends.' \
        RequestShareRemoval "'8'"
    sp_cancel removal

    grep -q '^GET .*/apps/files_sharing/api/v1/shares' "$log" ||
        fail "$gate" "the server log has no read of the shares, so it shows nothing"
    ! grep -E '^(POST|PUT|DELETE) ' "$log" ||
        fail "$gate" "the service sent a change to the server"
    [ ! -s "$log.changes" ] || fail "$gate" "the server was asked to change a share"

    sp_service_stop
    kill "$SP_IDENTITY_PID" "$SP_SERVER_PID" "$SP_XEV_PID" 2>/dev/null || true
    wait "$SP_IDENTITY_PID" "$SP_SERVER_PID" "$SP_XEV_PID" 2>/dev/null || true
    SP_IDENTITY_PID=""
    SP_SERVER_PID=""
    SP_XEV_PID=""
    pass "$gate" "(nested session, stand-in compositor and server) the built tuna-clouddrive beside a copy of the shell, both passing the unchanged executable checks, opens the real dialog for RequestShare for a person and for a public link, RequestShareChange and RequestShareRemoval, showing the file and the recipient or 'Anyone with the link' from the server; Escape and Cancel give the caller Declined, XTEST Return, space and a click on the confirming button leave the request unanswered, and the server receives no POST, PUT or DELETE. Not shown: that any input confirms here (G-CLOUDDRIVE-SHARE-PROMPT-DRM does)"
}
