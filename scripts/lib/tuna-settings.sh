# shellcheck shell=sh
# tuna_gsettings_set SCHEMA KEY VALUE and tuna_gsettings_reset SCHEMA KEY:
# `gsettings set` and `gsettings reset`, then wait until the shell has seen
# the new value.
#
# The proofs' keyfile GSettings backend tells the shell about a write only
# when its file monitor fires, tens of milliseconds later, so a key pressed
# or a call made straight after `gsettings set` can still meet the old value
# (#1809, #1997's G-BRIGHTNESS-FLOOR). Every proof that changes a setting
# while the shell runs uses these instead of `gsettings set` and `reset`.
#
# Sourcing this file exports TUNA_SETTINGS_PROBE=1, so a shell started
# afterwards owns org.tuna.Shell.SettingsProbe (crates/shell-gtk/src/
# settings_probe.rs) and answers which value its own GSettings backend holds;
# once that is the new value, every `changed` handler in the shell has run.
# Source it before the shell starts. With no probe on the session bus (no
# shell yet, a shell started without the variable, or a reference GNOME
# session) the write returns at once, as plain `gsettings set` did. A key
# the shell has no schema for returns at once too. If the shell has not
# caught up within TUNA_SETTINGS_WAIT seconds (default 10) the step warns on
# stderr and returns 0, so the gate that follows reports the real failure.

TUNA_SETTINGS_PROBE=1
export TUNA_SETTINGS_PROBE

# TEXT as a GVariant string literal.
tuna_settings_quote() {
    printf "'%s'" "$(printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e "s/'/\\\\'/g")"
}

# Whether the shell holds VALUE (as `gsettings get` prints it) for SCHEMA
# KEY: status 0 yes, 1 not yet, 2 nothing to wait for (no session bus, no
# shell owning the probe, or no such schema or key in the shell). Prints what the shell holds, as gdbus prints the
# reply.
tuna_settings_shell_holds() {
    # gdbus reads an argument that parses as a GVariant string as that
    # string ('gnome' arrives as gnome), so send each as a quoted literal.
    _tsh_out="$(gdbus call --session --timeout 2 \
        --dest org.tuna.Shell.SettingsProbe \
        --object-path /org/tuna/Shell/SettingsProbe \
        --method org.tuna.Shell.SettingsProbe.Holds \
        "$(tuna_settings_quote "$1")" "$(tuna_settings_quote "$2")" \
        "$(tuna_settings_quote "$3")" 2>&1)" || {
        # A busy shell that did not answer in time is "not yet". Anything
        # else (no session bus, no shell owning the probe, no such schema,
        # key or value type) leaves nothing to wait for.
        case $_tsh_out in
            *"Timeout was reached"* | *NoReply*) return 1 ;;
        esac
        return 2
    }
    printf '%s\n' "$_tsh_out"
    case $_tsh_out in
        "(true,"*) return 0 ;;
    esac
    return 1
}

tuna_gsettings_set() {
    gsettings set "$@" || return
    [ $# -eq 3 ] || return 0
    tuna_settings_wait "$1" "$2"
}

# tuna_gsettings_reset SCHEMA KEY: `gsettings reset`, then the same wait.
tuna_gsettings_reset() {
    gsettings reset "$@" || return
    [ $# -eq 2 ] || return 0
    tuna_settings_wait "$1" "$2"
}

# Wait until the shell holds what the keyfile now holds for SCHEMA KEY.
tuna_settings_wait() {
    _tgs_want="$(gsettings get "$1" "$2")" || return 0
    _tgs_end=$(($(date +%s) + ${TUNA_SETTINGS_WAIT:-10}))
    _tgs_polls=0
    while :; do
        _tgs_status=0
        _tgs_have="$(tuna_settings_shell_holds "$1" "$2" "$_tgs_want")" || _tgs_status=$?
        case $_tgs_status in
            0 | 2) return 0 ;;
        esac
        if [ "$(date +%s)" -ge "$_tgs_end" ]; then
            echo "tuna-settings: after ${TUNA_SETTINGS_WAIT:-10} s the shell still answers $_tgs_have for $1 $2, not $_tgs_want" >&2
            return 0
        fi
        _tgs_polls=$((_tgs_polls + 1))
        # Read the file again now and then, in case something else (the
        # shell itself) wrote the key since.
        if [ $((_tgs_polls % 20)) -eq 0 ]; then
            _tgs_want="$(gsettings get "$1" "$2")" || return 0
        fi
        sleep 0.05
    done
}
