#!/bin/sh
# Inside the reference container, for scripts/tuna-scroll-parity-proof
# --compositor mutter: Mutter 51 as a native display server on the host's
# vkms card ($SCROLL_CARD) with its libinput seat on the host's devices,
# GNOME's default settings, and the axis probe (/out/probe) fullscreen,
# logging to /out/probe.jsonl until the container is killed. libinput's own
# debug-events, from the image's libinput, logs to /out/libinput.txt.
set -eu
export XDG_RUNTIME_DIR=/tmp/xdg LANG=C.UTF-8 GSETTINGS_BACKEND=memory
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
dbus-daemon --session --address=unix:path=/tmp/sysbus --fork --nopidfile
export DBUS_SYSTEM_BUS_ADDRESS=unix:path=/tmp/sysbus
python3 /gref/scroll-logind.py >/tmp/logind.log 2>&1 &
for _ in $(seq 1 50); do grep -q ready /tmp/logind.log 2>/dev/null && break; sleep 0.1; done
rpm -q mutter libinput >/out/versions.txt
stdbuf -oL libinput debug-events >/out/libinput.txt 2>&1 &
# shellcheck disable=SC2016 # expands in the inner shell
exec dbus-run-session -- sh -c '
    mutter --wayland --no-x11 --display-server --wayland-display=tuna-scroll-parity \
        >/out/mutter-session.log 2>&1 &
    for _ in $(seq 1 300); do [ -S "$XDG_RUNTIME_DIR/tuna-scroll-parity" ] && break; sleep 0.1; done
    sleep 2
    WAYLAND_DISPLAY=tuna-scroll-parity /out/probe/tuna-axis-probe >/out/probe.jsonl 2>/out/probe.err &
    wait
'
