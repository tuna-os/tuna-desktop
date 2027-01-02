#!/bin/bash
# The Blood bar, the Blood settings app and a terminal on the Blood Wayland server: no wlroots,
# and no libwayland in any of the Blood programs.
# Clicks Activities with the stand-in pointer and writes what the server shows to shots/.
set -u
cd "$(dirname "$0")"
export XDG_RUNTIME_DIR=$(mktemp -d /tmp/xrt.XXXXXX) LANG=C.UTF-8
mkdir -p shots out
# A private stand-in for the system bus, with a mocked UPower at 76 percent.
BUS=$(dbus-daemon --session --fork --print-address=1 --print-pid=3 3>$XDG_RUNTIME_DIR/bus.pid)
export DBUS_SYSTEM_BUS_ADDRESS=$BUS
/usr/bin/python3.12 -m dbusmock --system --template upower >out/upower.log 2>&1 &
MOCK=$!
sleep 1
gdbus call --address "$BUS" --dest org.freedesktop.UPower --object-path /org/freedesktop/UPower \
  --method org.freedesktop.DBus.Mock.SetupDisplayDevice 2 2 76.0 38.0 50.0 8.0 3600 0 true battery-good-symbolic 1 >/dev/null
cat > "$XDG_RUNTIME_DIR/session.sh" <<SESSION
say() { python3 -I -c 'import os,socket,sys; s=socket.socket(socket.AF_UNIX); s.connect(os.environ["TUNA_BLOOD_SOCK"]); s.send(sys.argv[1].encode())' "\$1"; }
"$PWD/out/tuna-blood-bar" >"$PWD/out/bar.log" 2>&1 &
sleep 2
foot sh -c 'echo first window; sleep 20' &
sleep 1
"$PWD/out/tuna-blood-settings" --page widgets >"$PWD/out/settings.log" 2>&1 &
sleep 2
say 'move 45 16'
sleep 0.5
say click
sleep 20
SESSION
out/tuna-blood-server --seconds 10 --shot shots/server.ppm "sh $XDG_RUNTIME_DIR/session.sh" >out/server.log 2>&1 &
SERVER=$!
sleep 8
ps -o rss=,comm= -C tuna-blood-serv,tuna-blood-bar,tuna-blood-sett >out/rss.txt
wait $SERVER
echo "server exit $?"
kill $MOCK $(cat $XDG_RUNTIME_DIR/bus.pid) 2>/dev/null
rm -rf $XDG_RUNTIME_DIR
