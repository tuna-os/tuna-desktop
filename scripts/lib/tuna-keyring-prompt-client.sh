#!/bin/sh
# The real gnome-keyring clients behind the paired keyring dialog frames
# (P-SY-19, #2673). tests/gnome-reference/keyring-prompt.js runs it inside
# GNOME 51 and scripts/tuna-parity-capture --keyring-prompt-only inside Tuna
# Desktop, so both shells are asked for the same things in the same words.
#
# Usage: tuna-keyring-prompt-client.sh unlock|create DIR
#
# unlock  starts gnome-keyring-daemon with an unlocked login keyring, stores a
#         secret, locks the keyring and looks the secret up: the daemon asks
#         for the keyring's password (login-pass-1) until it gets it.
# create  asks the running daemon for a new keyring, so it asks for the new
#         keyring's password.
#
# DIR holds what they keep. Both wait for the dialog's answer.
set -eu
case "${1:-}" in unlock|create) [ $# -eq 2 ] ;; *) false ;; esac || { sed -n '7p' "$0" >&2; exit 2; }
HERE="$(cd -- "$(dirname -- "$0")" && pwd)"
if [ "$1" = create ]; then
    exec "${TUNA_KEYRING_PYTHON:-/usr/bin/python3}" "$HERE/tuna-keyring-prompter-probe.py" "$2/create.marker" create
fi
login=/org/freedesktop/secrets/collection/login
# The daemon keeps its keyrings under XDG_DATA_HOME: never the user's own.
XDG_DATA_HOME="$2/data"
export XDG_DATA_HOME
mkdir -p "$XDG_DATA_HOME"
# As root (GNOME's reference container) the daemon tries to drop its
# capabilities itself, and aborts where setgroups is denied: start it without any.
unprivileged=""
[ "$(id -u)" != 0 ] || unprivileged="setpriv --bounding-set=-all --inh-caps=-all"
# shellcheck disable=SC2086 # a command and its arguments
printf 'login-pass-1' | $unprivileged gnome-keyring-daemon --unlock --components=secrets \
    --control-directory="$XDG_RUNTIME_DIR/keyring"
owned=false
for _ in $(seq 1 100); do
    if gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets | grep -q true; then
        owned=true
        break
    fi
    sleep 0.1
done
[ "$owned" = true ] || { echo "gnome-keyring-daemon never owned org.freedesktop.secrets" >&2; exit 1; }
printf 'stored-secret-1' | secret-tool store --label="Tuna capture" app tuna-keyring-capture
gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
    --method org.freedesktop.Secret.Service.Lock "[objectpath '$login']" >/dev/null
gdbus call --session --dest org.freedesktop.secrets --object-path "$login" \
    --method org.freedesktop.DBus.Properties.Get org.freedesktop.Secret.Collection Locked | grep -q true ||
    { echo "the login keyring did not lock" >&2; exit 1; }
[ "$(secret-tool lookup app tuna-keyring-capture)" = stored-secret-1 ]
