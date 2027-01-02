#!/bin/bash
# D-Bus in Blood against zbus: clean build, rebuild after an edit, size, memory and speed.
# Run from anywhere; needs blood and cargo on PATH and dbus-daemon.
set -eu
cd "$(dirname "$0")/.."
export LANG=C.UTF-8
N=${N:-20000}
RUNS=${RUNS:-5}
db=$(mktemp -d)
clock() { local a b; a=$(date +%s%N); "$@" >/dev/null 2>&1; b=$(date +%s%N); echo $(( (b - a) / 1000000 )); }
median() { sort -n | sed -n "$(( (RUNS + 1) / 2 ))p"; }

(cd bench/rust && cargo fetch -q && cargo clean -q)
echo "build_ms blood_clean $(clock blood build dbusctl.main --release --db "$db" -o out/bench-dbus)"
echo "build_ms zbus_clean $(clock cargo build --release --manifest-path bench/rust/Cargo.toml --bin dbus-bench)"
cp dbusctl/main.blood "$db/main.blood"; cp bench/rust/src/bin/dbus-bench.rs "$db/dbus-bench.rs"
sed -i 's/hello from Blood"))/hello from Blood!"))/' dbusctl/main.blood
sed -i 's/hello from Blood",)/hello from Blood!",)/' bench/rust/src/bin/dbus-bench.rs
echo "build_ms blood_edit $(clock blood build dbusctl.main --release --db "$db" -o out/bench-dbus)"
echo "build_ms zbus_edit $(clock cargo build --release --manifest-path bench/rust/Cargo.toml --bin dbus-bench)"
cp "$db/main.blood" dbusctl/main.blood; cp "$db/dbus-bench.rs" bench/rust/src/bin/dbus-bench.rs
blood build dbusctl.main --release --db "$db" -o out/bench-dbus >/dev/null 2>&1
cargo build -q --release --manifest-path bench/rust/Cargo.toml --bin dbus-bench
cp bench/rust/target/release/dbus-bench out/bench-zbus
strip out/bench-dbus
echo "bytes blood $(stat -c %s out/bench-dbus)"
echo "bytes zbus $(stat -c %s out/bench-zbus)"

export DBUS_SESSION_BUS_ADDRESS=$(dbus-daemon --session --fork --print-address=1 --print-pid=3 3>"$db/bus.pid")
for side in blood:out/bench-dbus zbus:out/bench-zbus; do
  name=${side%%:*} bin=${side##*:}
  $bin serve >/dev/null 2>&1 & service=$!
  sleep 0.5
  for mode in ping call; do
    echo "us_per_call ${name}_$mode $(for _ in $(seq "$RUNS"); do $bin $mode "$N" 2>&1 | awk '{print $(NF-2)}'; done | median)"
  done
  echo "service_rss_kb $name $(ps -o rss= -p $service | tr -d ' ')"
  echo "client_peak_rss_kb $name $(/usr/bin/time -f %M $bin call "$N" 2>&1 | tail -1)"
  echo "threads $name $(ps -o nlwp= -p $service | tr -d ' ')"
  kill $service; wait $service 2>/dev/null || true
done
kill "$(cat "$db/bus.pid")"
rm -rf "$db"
