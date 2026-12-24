# shellcheck shell=bash
# Sourced by scripts/tuna-portal-security: name a failed journey's reason in a
# GitHub annotation.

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
