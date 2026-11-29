#!/bin/sh
# Inside the blur reference container: headless GNOME 51 running blur.js.
set -eu
export XDG_RUNTIME_DIR=/tmp/xdg GREF_OUT=/out LANG=C.UTF-8
export XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_DESKTOP=gnome
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
mkdir -p /root/.local/share/gnome-shell
touch /root/.local/share/gnome-shell/lock-warning-shown
rpm -q gnome-shell mutter gtk4 mesa-dri-drivers >/out/gnome-versions.txt
# GNOME Shell needs logind on a system bus; Tuna Desktop's proof stubs
# answer it, as in tests/gnome-reference/run.sh.
mkdir -p /tmp/backlight /run/systemd/seats
echo 500 >/tmp/backlight/brightness
echo 1000 >/tmp/backlight/max_brightness
dbus-daemon --session --address=unix:path=/tmp/sysbus --fork --nopidfile
export DBUS_SYSTEM_BUS_ADDRESS=unix:path=/tmp/sysbus
TUNA_STUB_SERVICES=ppd,logind,gdm python3 /proof-lib/tuna-service-stubs.py /tmp/backlight >/out/stubs.log 2>&1 &
sleep 1
# shellcheck disable=SC2016 # expands in the inner shell
exec dbus-run-session -- sh -c '
  gsettings set org.gnome.desktop.interface enable-animations false
  gsettings set org.gnome.shell welcome-dialog-last-shown-version "999"
  # The screen cast blur.js takes its frames from.
  pipewire >/out/pipewire.log 2>&1 &
  wireplumber >/out/wireplumber.log 2>&1 &
  sleep 1
  timeout 300 gnome-shell --headless --wayland --virtual-monitor 1920x1200 \
      --automation-script /bref/blur.js
'
