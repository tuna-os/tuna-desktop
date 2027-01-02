#!/bin/bash
# Varlink in Blood against the Rust `varlink` crate: clean build, rebuild after an edit, size, memory and speed.
# Run from anywhere; needs blood and cargo on PATH.
set -eu
cd "$(dirname "$0")/.."
export LANG=C.UTF-8
N=${N:-20000}
RUNS=${RUNS:-5}
db=$(mktemp -d)
clock() { local a b; a=$(date +%s%N); "$@" >/dev/null 2>&1; b=$(date +%s%N); echo $(( (b - a) / 1000000 )); }
median() { sort -n | sed -n "$(( (RUNS + 1) / 2 ))p"; }

(cd bench/rust && cargo fetch -q && cargo clean -q)
echo "build_ms blood_clean $(clock blood build varlink.main --release --db "$db" -o out/bench-varlink)"
echo "build_ms rust_clean $(clock cargo build --release --manifest-path bench/rust/Cargo.toml --bin varlink-bench)"
cp varlink/main.blood "$db/main.blood"; cp bench/rust/src/bin/varlink-bench.rs "$db/varlink-bench.rs"
sed -i 's/hello from Blood"))/hello from Blood!"))/' varlink/main.blood
sed -i 's/hello from Blood".to_string/hello from Blood!".to_string/' bench/rust/src/bin/varlink-bench.rs
echo "build_ms blood_edit $(clock blood build varlink.main --release --db "$db" -o out/bench-varlink)"
echo "build_ms rust_edit $(clock cargo build --release --manifest-path bench/rust/Cargo.toml --bin varlink-bench)"
cp "$db/main.blood" varlink/main.blood; cp "$db/varlink-bench.rs" bench/rust/src/bin/varlink-bench.rs
blood build varlink.main --release --db "$db" -o out/bench-varlink >/dev/null 2>&1
cargo build -q --release --manifest-path bench/rust/Cargo.toml --bin varlink-bench
cp bench/rust/target/release/varlink-bench out/bench-varlink-rs
strip out/bench-varlink
echo "bytes blood $(stat -c %s out/bench-varlink)"
echo "bytes rust $(stat -c %s out/bench-varlink-rs)"

for side in blood:out/bench-varlink rust:out/bench-varlink-rs; do
  name=${side%%:*} bin=${side##*:} sock="$db/$name.sock"
  $bin serve "$sock" >/dev/null 2>&1 & service=$!
  sleep 0.5
  echo "us_per_call ${name}_ping $(for _ in $(seq "$RUNS"); do $bin call "$sock" "$N" 2>&1 | awk '{print $(NF-2)}'; done | median)"
  echo "service_rss_kb $name $(ps -o rss= -p $service | tr -d ' ')"
  echo "client_peak_rss_kb $name $(/usr/bin/time -f %M $bin call "$sock" "$N" 2>&1 | tail -1)"
  echo "threads $name $(ps -o nlwp= -p $service | tr -d ' ')"
  kill $service; wait $service 2>/dev/null || true
done
rm -rf "$db"
