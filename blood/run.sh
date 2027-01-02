#!/bin/bash
# Runs the Blood compositor headless with the Blood bar and two terminals, takes screenshots,
# then clicks Activities with a virtual pointer.
set -u
cd "$(dirname "$0")"
export XDG_RUNTIME_DIR=$(mktemp -d /tmp/xrt.XXXXXX)
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 LANG=C.UTF-8
mkdir -p shots
# A private stand-in for the system bus, with a mocked UPower at 76 percent.
BUS=$(dbus-daemon --session --fork --print-address=1 --print-pid=3 3>$XDG_RUNTIME_DIR/bus.pid)
export DBUS_SYSTEM_BUS_ADDRESS=$BUS
/usr/bin/python3.12 -m dbusmock --system --template upower >out/upower.log 2>&1 &
MOCK=$!
sleep 1
gdbus call --address "$BUS" --dest org.freedesktop.UPower --object-path /org/freedesktop/UPower \
  --method org.freedesktop.DBus.Mock.SetupDisplayDevice 2 2 76.0 38.0 50.0 8.0 3600 0 true battery-good-symbolic 1 >/dev/null
out/tuna-blood "$PWD/out/tuna-blood-bar >$PWD/out/bar.log 2>&1" >out/comp.log 2>&1 &
COMP=$!
sleep 2
export WAYLAND_DISPLAY=$(ls $XDG_RUNTIME_DIR | grep -m1 '^wayland-[0-9]*$')
foot -e sh -c 'echo first window; sleep 60' >/dev/null 2>&1 &
sleep 1
foot -e sh -c 'echo second window; sleep 60' >/dev/null 2>&1 &
sleep 2
grim shots/desktop.png
wlrctl pointer move -2000 -2000
wlrctl pointer move 45 16
sleep 0.5
wlrctl pointer click left
sleep 1.5
grim shots/overview.png
ps -o pid,rss,comm -C tuna-blood,tuna-blood-bar > out/rss.txt
# Click a window to leave the overview, then open it again from the keyboard with Super+O.
wlrctl pointer move 300 300
wlrctl pointer click left
sleep 1
grim shots/picked.png
wlrctl keyboard type o modifiers SUPER
sleep 1
grim shots/keys.png
kill $COMP; wait $COMP; echo "compositor exit $?"
kill $MOCK $(cat $XDG_RUNTIME_DIR/bus.pid) 2>/dev/null
rm -rf $XDG_RUNTIME_DIR
