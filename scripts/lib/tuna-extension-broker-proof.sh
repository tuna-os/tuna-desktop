# Sourced by tuna-gtk-shell-proof: the --extension-broker-only slice, a
# session whose extensions run under tuna-extension-broker instead of the
# shell (TUNA_EXTENSION_BROKER=1, #1902, docs/adr/0014).
#   G-EXTENSION-BROKER-SHELL  killing the real shell restarts neither the
#                             broker nor the extension; the new shell draws
#                             the extension's contribution again, as it
#                             was, and a press still reaches the extension;
#                             the service lists the extension's sandbox
#                             status before and after;
#                             then Restart, over the shell's D-Bus service,
#                             replaces the extension's process but not the
#                             broker (#2552);
#                             then the extension's executable, a private
#                             copy, is replaced in one step: only the
#                             extension is restarted, on the new file;
#                             then the Search sample, as in
#                             G-EXTENSION-SEARCH: text without its prefix
#                             never reaches it, its row is listed, and
#                             choosing the row reports back;
#                             last `tuna-extensions dev`: the shell itself
#                             runs that extension, streams its stderr to the
#                             command, runs a rebuild and removes it when the
#                             command ends, all beside the same broker

extension_broker_shell_setup() {
    TUNA_EXTENSION_BROKER=1
    export TUNA_EXTENSION_BROKER
}

# The one process whose parent is $1 and whose command is $2.
ebs_child() {
    _pid="$(pgrep -P "$1" -f "(^|/)$2\$" || true)"
    case "$_pid" in ''|*[!0-9]*) return 1 ;; esac
    echo "$_pid"
}
ebs_fail() {
    scrot "$ARTIFACTS/extension-broker-fail.png" >/dev/null 2>&1 || true
    fail G-EXTENSION-BROKER-SHELL "$1"
}
# ebs_wait LABEL: the panel shows an item of that accessible name.
ebs_wait() {
    for _ in $(seq 1 40); do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$EBS_DUMP" 20 >/dev/null 2>&1 &&
            showing "$EBS_DUMP" "$1" && return 0
        sleep 0.5
    done
    return 1
}
ebs_press() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$EBS_DUMP" 20 --press "$1" >/dev/null 2>&1
}

# The sandbox status that the shell's D-Bus service lists for extension $1.
ebs_sandbox_status() {
    gdbus call --session --dest org.tuna.Shell.Extensions --object-path /org/tuna/Shell/Extensions \
        --method org.tuna.Shell.Extensions.List 2>/dev/null |
        "$PY" -c 'import ast, json, sys
raw = sys.stdin.read().strip()
items = json.loads(ast.literal_eval(raw)[0]) if raw else []
print(next((i.get("sandbox_status", "") for i in items if i.get("id") == sys.argv[1]), ""))' "$1" 2>/dev/null
}
# ebs_expect_sandbox WHEN: the sample's manifest has no [sandbox] table.
ebs_expect_sandbox() {
    _status="$(ebs_sandbox_status "$EBS_ID" || true)"
    [ "$_status" = "not sandboxed" ] ||
        ebs_fail "$1 the listed sandbox status is '$_status', not 'not sandboxed'"
}

# ebs_retry COMMAND...: until it succeeds, for 20 s.
ebs_retry() {
    for _ in $(seq 1 40); do
        "$@" && return 0
        sleep 0.5
    done
    return 1
}
ebs_hidden() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$EBS_DUMP" 20 >/dev/null 2>&1 &&
        hidden "$EBS_DUMP" "$1"
}
# The shell answers List, and EXT_DEV_ID is not in it.
ebs_dev_absent() {
    gdbus call --session --dest org.tuna.Shell.Extensions --object-path /org/tuna/Shell/Extensions \
        --method org.tuna.Shell.Extensions.List 2>/dev/null |
        "$PY" -c 'import ast, json, sys
items = json.loads(ast.literal_eval(sys.stdin.read().strip())[0])
sys.exit(any(i.get("id") == sys.argv[1] for i in items))' "$EXT_DEV_ID" 2>/dev/null
}
ebs_broker_idle() {
    ! pgrep -P "$ebs_broker" -f '(^|/)tuna-extension-hello$' >/dev/null
}
# ebs_dev_build VERSION: put the wrapper's build VERSION in place in one step.
# It says so on stderr, then becomes the sample.
ebs_dev_build() {
    printf '#!/bin/sh\necho "%s %s" >&2\nexec "%s"\n' "$EBS_DEV_LINE" "$1" "$EBS_COPY" >"$EBS_DEV_WRAP.new"
    chmod +x "$EBS_DEV_WRAP.new"
    mv -f "$EBS_DEV_WRAP.new" "$EBS_DEV_WRAP"
}
# ebs_dev_expect WHEN: the shell, not the broker, runs the extension. Sets
# ebs_dev to its pid.
ebs_dev_expect() {
    ext_guard_wait "$EXT_DEV_ID" running ||
        ebs_fail "$1 the development extension is not running (state $(ext_guard_state "$EXT_DEV_ID"))"
    ebs_wait "Hello" || ebs_fail "$1 the development extension's indicator never showed"
    ebs_dev="$(ebs_child "$ebs_new_shell" tuna-extension-hello)" ||
        ebs_fail "$1 the development extension is not the shell's child"
    ebs_child "$ebs_broker" tuna-extension-hello >/dev/null &&
        ebs_fail "$1 the broker runs the development extension as well"
    [ "$(ebs_child "$COMPOSITOR_PID" tuna-extension-broker || true)" = "$ebs_broker" ] ||
        ebs_fail "$1 the broker (pid $ebs_broker) was replaced"
}
# `tuna-extensions dev` with the switch on, with nothing else enabled.
ebs_dev_gate() {
    EBS_CLI="${TUNA_PROOF_BIN_DIR:-$ROOT/target/debug}/tuna-extensions"
    [ -x "$EBS_CLI" ] || ebs_fail "no developer CLI at $EBS_CLI"
    EXT_DEV_ID=org.tuna.extensions.BrokerDevelopment
    # Outside the directories the shell discovers.
    EBS_DEV_MANIFEST="$ARTIFACTS/$EXT_DEV_ID.toml"
    EBS_DEV_WRAP="$OWNED_RUNTIME/extension-broker-proof/dev-wrapper"
    EBS_DEV_STDERR="$ARTIFACTS/extension-broker-dev.stderr"
    EBS_DEV_LINE="broker development build"
    ebs_dev_build v1
    cat >"$EBS_DEV_MANIFEST" <<EXT
id = "$EXT_DEV_ID"
name = "Broker development"
exec = "$EBS_DEV_WRAP"
api = 1
capabilities = ["add-indicator", "add-quick-settings-toggle", "send-notification"]
EXT
    ebs_retry ebs_dev_absent || ebs_fail "the development ID was already listed"
    ebs_retry ebs_hidden "Hello" || ebs_fail "an indicator of the sample was left before dev"
    ebs_retry ebs_broker_idle || ebs_fail "the broker still runs a sample before dev"
    "$EBS_CLI" dev "$EBS_DEV_MANIFEST" >"$ARTIFACTS/extension-broker-dev.stdout" 2>"$EBS_DEV_STDERR" &
    EXT_DEV_PID=$!
    ebs_retry grep -Fxq "$EBS_DEV_LINE v1" "$EBS_DEV_STDERR" ||
        ebs_fail "dev did not stream the extension's raw stderr"
    ebs_retry grep -Fxq "tuna-shell-gtk: $EXT_DEV_ID started with extension API 1" "$EBS_DEV_STDERR" ||
        ebs_fail "dev did not print what the shell answered hello with"
    ebs_dev_expect "after dev started"
    ebs_dev_first="$ebs_dev"

    ebs_dev_build v2
    ebs_retry grep -Fxq "$EBS_DEV_LINE v2" "$EBS_DEV_STDERR" || ebs_fail "dev did not run the rebuilt executable"
    # The old process has up to 2 s to leave.
    end=$(($(date +%s) + 20))
    while :; do
        ebs_dev="$(ebs_child "$ebs_new_shell" tuna-extension-hello || true)"
        [ -n "$ebs_dev" ] && [ "$ebs_dev" != "$ebs_dev_first" ] && break
        [ "$(date +%s)" -le "$end" ] || ebs_fail "the rebuild did not replace the process (pid $ebs_dev_first)"
        sleep 0.2
    done
    ebs_dev_expect "after the rebuild"

    kill -TERM "$EXT_DEV_PID" || ebs_fail "dev exited before it was ended"
    ebs_retry ebs_dev_absent || ebs_fail "the shell still lists the extension after dev ended"
    ebs_retry ebs_hidden "Hello" || ebs_fail "the extension's indicator stayed after dev ended"
    wait "$EXT_DEV_PID" 2>/dev/null || true
    EXT_DEV_PID=
    [ "$(ebs_child "$COMPOSITOR_PID" tuna-extension-broker || true)" = "$ebs_broker" ] ||
        ebs_fail "ending dev replaced the broker (pid $ebs_broker)"
    rm -f "$EBS_DEV_MANIFEST"
}

extension_broker_shell_gate() {
    EBS_BIN="${TUNA_PROOF_BIN_DIR:-$ROOT/target/debug}/tuna-extension-hello"
    [ -x "$EBS_BIN" ] || ebs_fail "no sample extension at $EBS_BIN"
    # A copy to replace below, under the name ebs_child looks for.
    EBS_COPY="$OWNED_RUNTIME/extension-broker-proof/tuna-extension-hello"
    mkdir -p "${EBS_COPY%/*}"
    install -m 755 "$EBS_BIN" "$EBS_COPY" || ebs_fail "could not copy the sample extension"
    EBS_ID=org.tuna.extensions.BrokerIdle
    EBS_DUMP="$ARTIFACTS/a11y-extension-broker.json"
    EBS_MANIFEST="$XDG_DATA_HOME/tuna/extensions/$EBS_ID.toml"
    mkdir -p "$XDG_DATA_HOME/tuna/extensions"
    cat >"$EBS_MANIFEST" <<EXT
id = "$EBS_ID"
name = "Broker idle"
description = "Proof sample"
exec = "$EBS_COPY"
api = 1
capabilities = ["add-indicator", "add-quick-settings-toggle", "send-notification"]
EXT
    tuna_gsettings_set org.tuna.shell.extensions enabled-extensions "['$EBS_ID']"
    ext_guard_wait "$EBS_ID" running || ebs_fail "the extension never ran (state $(ext_guard_state "$EBS_ID"))"
    ebs_wait "Hello" || ebs_fail "the extension's indicator never showed"
    ebs_expect_sandbox "before the shell is killed"

    ebs_shell="$(a11y_shell_pid)" || ebs_fail "expected exactly one owned shell"
    ebs_broker="$(ebs_child "$COMPOSITOR_PID" tuna-extension-broker)" ||
        ebs_fail "the compositor runs no extension broker"
    ebs_extension="$(ebs_child "$ebs_broker" tuna-extension-hello)" ||
        ebs_fail "the extension is not the broker's child"
    ebs_child "$ebs_shell" tuna-extension-hello >/dev/null &&
        ebs_fail "the shell runs the extension as well"

    # The count lives in the extension's memory: a new process starts at 0.
    ebs_press "Hello" || ebs_fail "could not press the indicator"
    ebs_wait "Hello ×1" || ebs_fail "the press never reached the extension"
    # Past the crash guard's window (1.5 s), or the restarted shell would
    # hold the extension back.
    sleep 3
    EXT_GUARD_FROM="$(wc -c <"$LOG")"
    kill -KILL "$ebs_shell"
    end=$(($(date +%s) + 20))
    while :; do
        ebs_new_shell="$(a11y_shell_pid || true)"
        [ -n "$ebs_new_shell" ] && [ "$ebs_new_shell" != "$ebs_shell" ] && break
        [ "$(date +%s)" -le "$end" ] || ebs_fail "the supervisor did not restart the shell"
        sleep 0.2
    done
    ext_guard_wait "$EBS_ID" running ||
        ebs_fail "the restarted shell does not report the extension running (state $(ext_guard_state "$EBS_ID"))"
    ebs_wait "Hello ×1" || ebs_fail "the contribution did not come back as it was"
    ebs_expect_sandbox "after the shell is killed"
    # Read by shell_stable_gate: the one deliberate exit.
    EXT_GUARD_TO="$(wc -c <"$LOG")"
    ebs_press "Hello ×1" || ebs_fail "could not press the indicator after the restart"
    ebs_wait "Hello ×2" || ebs_fail "a press after the restart never reached the extension"
    [ "$(ebs_child "$COMPOSITOR_PID" tuna-extension-broker || true)" = "$ebs_broker" ] ||
        ebs_fail "the broker (pid $ebs_broker) did not survive the shell"
    [ "$(ebs_child "$ebs_broker" tuna-extension-hello || true)" = "$ebs_extension" ] ||
        ebs_fail "the extension (pid $ebs_extension) did not survive the shell"
    scrot "$ARTIFACTS/extension-broker.png" >/dev/null 2>&1 || true
    gdbus call --session --dest org.tuna.Shell.Extensions --object-path /org/tuna/Shell/Extensions \
        --method org.tuna.Shell.Extensions.Restart "$EBS_ID" >/dev/null ||
        ebs_fail "the Restart call failed"
    end=$(($(date +%s) + 20))
    while :; do
        ebs_restarted="$(ebs_child "$ebs_broker" tuna-extension-hello || true)"
        [ -n "$ebs_restarted" ] && [ "$ebs_restarted" != "$ebs_extension" ] && break
        [ "$(date +%s)" -le "$end" ] || ebs_fail "Restart did not replace the extension (pid $ebs_extension)"
        sleep 0.2
    done
    # A new process counts from 0 again.
    ebs_wait "Hello" || ebs_fail "the restarted extension's indicator never showed"
    ext_guard_wait "$EBS_ID" running ||
        ebs_fail "the shell does not report the restarted extension running (state $(ext_guard_state "$EBS_ID"))"
    [ "$(ebs_child "$COMPOSITOR_PID" tuna-extension-broker || true)" = "$ebs_broker" ] ||
        ebs_fail "Restart replaced the broker (pid $ebs_broker)"

    # Pressed first, so that only a new process shows "Hello" again.
    ebs_press "Hello" || ebs_fail "could not press the indicator before the replacement"
    ebs_wait "Hello ×1" || ebs_fail "the press before the replacement never reached the extension"
    install -m 755 "$EBS_BIN" "$EBS_COPY.new" || ebs_fail "could not copy the replacement"
    mv -f "$EBS_COPY.new" "$EBS_COPY"
    end=$(($(date +%s) + 20))
    while :; do
        ebs_replaced="$(ebs_child "$ebs_broker" tuna-extension-hello || true)"
        [ -n "$ebs_replaced" ] && [ "$ebs_replaced" != "$ebs_restarted" ] && break
        [ "$(date +%s)" -le "$end" ] ||
            ebs_fail "the extension (pid $ebs_restarted) was not restarted when its executable was replaced"
        sleep 0.2
    done
    ebs_wait "Hello" || ebs_fail "the indicator did not return after the executable was replaced"
    ext_guard_wait "$EBS_ID" running ||
        ebs_fail "the shell does not report the replaced extension running (state $(ext_guard_state "$EBS_ID"))"
    [ "$(ebs_child "$COMPOSITOR_PID" tuna-extension-broker || true)" = "$ebs_broker" ] ||
        ebs_fail "replacing the executable replaced the broker (pid $ebs_broker)"
    tuna_gsettings_set org.tuna.shell.extensions enabled-extensions "[]"
    rm -f "$EBS_MANIFEST"

    # Overview search over the link, with extension_search_gate's helpers.
    XS_BIN="$EBS_BIN"
    xs_enable G-EXTENSION-BROKER-SHELL extension-broker-search
    ebs_child "$ebs_broker" tuna-extension-hello >/dev/null ||
        xs_fail "the search sample is not the broker's child"
    xs_expect_unaddressed
    xs_expect_chosen
    tuna_gsettings_set org.tuna.shell.extensions enabled-extensions "[]"
    rm -f "$XS_MANIFEST"

    ebs_dev_gate
    pass G-EXTENSION-BROKER-SHELL "with TUNA_EXTENSION_BROKER=1 a killed shell left the broker (pid $ebs_broker) and the extension (pid $ebs_extension) running; the restarted shell (pid $ebs_shell to $ebs_new_shell) shows the contribution as it was, lists its sandbox status as before (not sandboxed), and a press reaches the same process; Restart then replaced only the extension (pid $ebs_extension to $ebs_restarted), as did replacing its executable (to pid $ebs_replaced); a search extension is sent nothing without its prefix, lists its row in the overview with it, and hears the row chosen; tuna-extensions dev ran its extension under the shell (pid $ebs_dev_first, rebuilt as $ebs_dev), not the broker, streamed its stderr and removed it on exit"
}
