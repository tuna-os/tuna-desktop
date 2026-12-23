# shellcheck shell=bash
# Sourced by sound-run.sh and scripts/tuna-portal-security: name a failed
# journey's reason in a GitHub annotation.

# journey_reason LOG STATUS: LOG's last non-empty line, cut to 1000 characters
# and then escaped for a workflow command, or the status without such a line.
journey_reason() {
    local reason=''
    [ ! -f "$1" ] || reason="$({ LC_ALL=C grep -a '[^[:space:]]' "$1" || true; } | tail -n 1)"
    reason="${reason:-failed with status $2}"
    reason="${reason:0:1000}"
    reason="${reason//%/%25}"
    reason="${reason//$'\r'/%0D}"
    printf '%s\n' "${reason//$'\n'/%0A}"
}

# report_only_journey LOG ASSERTIONS PASS_LINE COMMAND...: run COMMAND into LOG
# and append PASS_LINE to ASSERTIONS. A failure succeeds too, with LOG on stderr
# and a warning annotation in place of the assertion.
report_only_journey() {
    local log=$1 assertions=$2 pass=$3 status=0
    shift 3
    "$@" > "$log" 2>&1 || status=$?
    if [ "$status" -eq 0 ]; then
        printf '%s\n' "$pass" >> "$assertions"
        return
    fi
    cat "$log" >&2
    printf '::warning title=%s (report-only)::%s\n' "${pass%% *}" "$(journey_reason "$log" "$status")"
}
