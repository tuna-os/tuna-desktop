#!/usr/bin/env bash
# Real-hardware power, RAM and CPU benchmark of the running desktop.
#
# Runs unchanged under Tuna (Ohio) and GNOME (Utah) on himachal (Intel Core
# Ultra 5 125H, Arc iGPU, 1920x1200 eDP), or any laptop with RAPL and a
# battery. It drives the logged-in session through a uinput keyboard and
# mouse with the same workload as the VM benchmark (scripts/bench-vs-gnome),
# and samples RAPL and the battery once a second. docs/benchmarks.md has the
# method; tuna-desktop#1518 tracks the runs.
#
#   sudo ./himachal-bench.sh [options]
#
#   --user NAME        session user (default: the owner of the active
#                      graphical session)
#   --runs N           runs back to back (default 3), 60 s apart
#   --brightness PCT   backlight during the run (default 40); restored after
#   --check            preflight checks only: changes nothing, then exits
#   --quick            short phases, to see the wiring work (~3 min); its
#                      results are labelled *-quick and are not results
#   --yes              do not wait for Enter before starting
#   --allow-ac         run on AC power (results are then not power results)
#   --previous DIR     the ~/bench of the previous release: the report flags a
#                      rise in idle watts or a shallower package C-state
#   --powertop         also run powertop over the idle phases (off by default:
#                      powertop may load kernel modules, and Utah may not
#                      ship it; wakeups are counted from /proc either way)
#
# Output: ~USER/bench/<desktop>-<timestamp>/ per run, with summary.json,
# samples.csv (one row a second: RAPL joules, battery W, CPU, memory),
# processes.json and run.log; and ~USER/bench/report.md over every run so far.
#
# Safety: read-only on the system except the backlight, which is restored on
# exit, Ctrl-C or SIGTERM. The workload opens its own GTK windows in the
# session and closes them; it holds an idle inhibitor (no blank, lock or
# suspend) only while it runs. Nothing is installed, no setting is written,
# and nothing here reboots or powers off. Do not touch the keyboard, mouse or
# lid while it runs: the uinput keys go to whatever has focus.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
WORKLOAD="$HERE/bench_workload.py"
REPORT="$HERE/bench_report.py"
[ -f "$WORKLOAD" ] || WORKLOAD="$HERE/lib/bench_workload.py"
[ -f "$REPORT" ] || REPORT="$HERE/lib/bench_report.py"

USER_NAME="" RUNS=3 BRIGHTNESS_PCT=40 CHECK=0 QUICK=0 YES=0 ALLOW_AC=0 POWERTOP=0 PREVIOUS=""
while [ $# -gt 0 ]; do
	case "$1" in
	--user) USER_NAME=$2; shift 2 ;;
	--runs) RUNS=$2; shift 2 ;;
	--brightness) BRIGHTNESS_PCT=$2; shift 2 ;;
	--check) CHECK=1; shift ;;
	--quick) QUICK=1; shift ;;
	--yes) YES=1; shift ;;
	--allow-ac) ALLOW_AC=1; shift ;;
	--previous) PREVIOUS=$2; shift 2 ;;
	--powertop) POWERTOP=1; shift ;;
	-h | --help) sed -n '2,37p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
	*) echo "unknown option: $1" >&2; exit 2 ;;
	esac
done

say() { printf '[%(%H:%M:%S)T] %s\n' -1 "$*"; }
warn() { say "WARNING: $*"; WARNINGS=$((WARNINGS + 1)); }
fail() { say "STOP: $*"; FAILS=$((FAILS + 1)); }
WARNINGS=0 FAILS=0

[ "$(id -u)" -eq 0 ] || { echo "run as root: sudo $0 $*" >&2; exit 1; }
[ -f "$WORKLOAD" ] || { echo "missing $WORKLOAD" >&2; exit 1; }
[ -z "$PREVIOUS" ] || [ -d "$PREVIOUS" ] || { echo "--previous: no directory $PREVIOUS" >&2; exit 2; }
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }

# ---------------------------------------------------------------- session --
if [ -z "$USER_NAME" ]; then
	while read -r sid _ user _; do
		[ -n "$sid" ] || continue
		props=$(loginctl show-session "$sid" -p Type -p Active -p Class 2>/dev/null || true)
		if grep -qE '^Type=(wayland|x11)' <<<"$props" && grep -q '^Active=yes' <<<"$props" \
			&& grep -q '^Class=user' <<<"$props"; then
			USER_NAME=$user
			break
		fi
	done < <(loginctl list-sessions --no-legend 2>/dev/null)
fi
[ -n "$USER_NAME" ] || { echo "no active graphical session; log in first or pass --user" >&2; exit 1; }
USER_UID=$(id -u "$USER_NAME")
USER_HOME=$(getent passwd "$USER_NAME" | cut -d: -f6)

if pgrep -u "$USER_UID" -x gnome-shell >/dev/null; then
	DESKTOP=gnome
elif pgrep -u "$USER_UID" -x tuna-compositor >/dev/null; then
	DESKTOP=tuna
else
	echo "neither gnome-shell nor tuna-compositor runs for $USER_NAME" >&2
	exit 1
fi
# shellcheck source=/dev/null
. /etc/os-release
say "desktop: $DESKTOP on ${PRETTY_NAME:-$ID} ($(uname -r)), user $USER_NAME"

# --------------------------------------------------------------- preflight --
on_ac=0
for ps in /sys/class/power_supply/*; do
	[ "$(cat "$ps/type" 2>/dev/null)" = Mains ] && [ "$(cat "$ps/online" 2>/dev/null)" = 1 ] && on_ac=1
done
BAT=$(for b in /sys/class/power_supply/BAT*; do [ "$(cat "$b/type" 2>/dev/null)" = Battery ] && echo "$b" && break; done)
if [ -z "$BAT" ]; then
	fail "no battery under /sys/class/power_supply"
elif [ "$on_ac" = 1 ]; then
	if [ "$ALLOW_AC" = 1 ]; then warn "on AC power (--allow-ac): battery figures are meaningless"
	else fail "on AC power: unplug the charger (or pass --allow-ac for a wiring test)"; fi
else
	cap=$(cat "$BAT/capacity" 2>/dev/null || echo 0)
	say "on battery: $BAT at ${cap}%"
	need=$((QUICK ? 15 : 25 * RUNS / 3 + 15))
	[ "$cap" -ge "$need" ] || fail "battery at ${cap}%, want at least ${need}% for $RUNS run(s)"
	[ -r "$BAT/power_now" ] || [ -r "$BAT/current_now" ] || warn "battery reports neither power_now nor current_now"
fi

RAPL=/sys/class/powercap/intel-rapl:0
if [ -r "$RAPL/energy_uj" ]; then
	say "RAPL: $(for z in /sys/class/powercap/intel-rapl:*; do [ -r "$z/energy_uj" ] && printf '%s=%s ' "${z##*/}" "$(cat "$z/name")"; done)"
else
	fail "no readable $RAPL/energy_uj"
fi

BL=""
for b in /sys/class/backlight/*; do [ -e "$b/brightness" ] && { BL=$b; break; }; done
[ -n "$BL" ] || fail "no backlight under /sys/class/backlight"

wifi_on=0
if command -v nmcli >/dev/null; then
	[ "$(nmcli radio wifi 2>/dev/null)" = enabled ] && wifi_on=1
	say "Wi-Fi: $(nmcli -t -f DEVICE,TYPE,STATE device 2>/dev/null | grep ':wifi:' | tr '\n' ' ')"
else
	for r in /sys/class/rfkill/rfkill*; do
		[ "$(cat "$r/type" 2>/dev/null)" = wlan ] && [ "$(cat "$r/soft")$(cat "$r/hard")" = 00 ] && wifi_on=1
	done
fi
[ "$wifi_on" = 1 ] || fail "Wi-Fi is off: turn it on (the benchmark leaves radios alone)"

# Applications the user started: app scopes and services in the user manager,
# minus autostart services and the desktop's own session units.
apps=$(systemctl --user -M "$USER_NAME@" list-units --type=scope,service --state=running --no-legend --plain 2>/dev/null \
	| awk '{print $1}' | grep -E '^app-' | grep -vE '@autostart\.service$|^app-(gnome|org\.gnome\.(SettingsDaemon|Evolution-alarm-notify|Shell|Software)|tuna)' || true)
flatpaks=$(runuser -u "$USER_NAME" -- env XDG_RUNTIME_DIR="/run/user/$USER_UID" flatpak ps --columns=application 2>/dev/null | sort -u || true)
if [ -n "$apps$flatpaks" ]; then
	warn "other applications are open; close them for a clean run:"
	printf '%s\n' "$apps" "$flatpaks" | sed '/^$/d; s/^/    /'
fi
load=$(cut -d' ' -f1 /proc/loadavg)
awk -v l="$load" 'BEGIN { exit !(l > 1.0) }' && warn "load average is $load: something is busy"
if command -v tlp-stat >/dev/null || systemctl is-active -q power-profiles-daemon 2>/dev/null; then
	command -v powerprofilesctl >/dev/null && say "power profile: $(powerprofilesctl get 2>/dev/null || echo unknown)"
fi

if [ "$FAILS" -gt 0 ]; then
	say "$FAILS check(s) failed; nothing was changed."
	exit 1
fi
say "preflight passed with $WARNINGS warning(s)"
[ "$CHECK" = 1 ] && exit 0

# -------------------------------------------------------------- brightness --
BL_ORIG=$(cat "$BL/brightness")
BL_MAX=$(cat "$BL/max_brightness")
BL_SET=$((BL_MAX * BRIGHTNESS_PCT / 100))
restore() {
	local rc=$?
	trap - EXIT INT TERM HUP
	echo "$BL_ORIG" > "$BL/brightness" 2>/dev/null && say "backlight restored to $BL_ORIG/$BL_MAX"
	[ -n "${OUT:-}" ] && [ -d "$OUT" ] && chown -R "$USER_UID:$(id -g "$USER_NAME")" "$USER_HOME/bench" 2>/dev/null
	exit "$rc"
}
trap restore EXIT
# Ctrl-C reaches the workload too (same process group): it releases every
# key, closes its windows and inhibitor and writes summary.json first; bash
# runs this trap once it has exited. tee -i ignores the Ctrl-C so the
# workload's last lines are still logged.
trap 'say "interrupted"; exit 130' INT TERM HUP

if [ "$YES" != 1 ]; then
	say "About to run $RUNS run(s) of about $((QUICK ? 3 : 20)) minutes each on $DESKTOP."
	say "Hands off the keyboard, mouse and lid until it finishes. Ctrl-C stops it cleanly."
	read -r -p "Press Enter to start, Ctrl-C to cancel: " _
fi

echo "$BL_SET" > "$BL/brightness"
say "backlight fixed at $BL_SET/$BL_MAX (${BRIGHTNESS_PCT}%), was $BL_ORIG"

ARGS=()
[ "$POWERTOP" = 1 ] || ARGS+=(--no-powertop)
LABEL=$DESKTOP
if [ "$QUICK" = 1 ]; then
	ARGS+=(--idle-seconds 20 --overview-cycles 3 --windows 2 --appgrid-cycles 1 --type-seconds 5
		--spinner-seconds 10 --paint-seconds 10
		--settle-seconds 5 --settle-quiet-max 0)
	LABEL="$DESKTOP-quick"
fi

mkdir -p "$USER_HOME/bench"
for run in $(seq 1 "$RUNS"); do
	OUT="$USER_HOME/bench/$DESKTOP-$(date +%Y%m%d-%H%M%S)"
	mkdir -p "$OUT"
	{
		echo "desktop=$DESKTOP label=$LABEL run=$run/$RUNS os=${PRETTY_NAME:-$ID} kernel=$(uname -r)"
		echo "backlight=$BL_SET/$BL_MAX battery=${BAT:-none} on_ac=$on_ac"
		echo "warnings=$WARNINGS apps=${apps//$'\n'/ } ${flatpaks//$'\n'/ }"
		command -v powerprofilesctl >/dev/null && echo "power_profile=$(powerprofilesctl get 2>/dev/null)"
	} > "$OUT/run.log"
	say "run $run/$RUNS -> $OUT"
	python3 "$WORKLOAD" --user "$USER_NAME" --out "$OUT" --label "$LABEL" --power "${ARGS[@]}" \
		2>&1 | tee -i -a "$OUT/run.log"
	bl_now=$(cat "$BL/brightness")
	[ "$bl_now" = "$BL_SET" ] || { warn "the desktop changed the backlight to $bl_now during the run"; echo "backlight_changed_to=$bl_now" >> "$OUT/run.log"; }
	echo "$BL_SET" > "$BL/brightness"
	[ "$run" -lt "$RUNS" ] && { say "cooling down 60 s"; sleep 60; }
done

rc=0
python3 "$REPORT" "$USER_HOME/bench" ${PREVIOUS:+--previous "$PREVIOUS"} > "$USER_HOME/bench/report.md" 2>&1 || rc=$?
if [ -n "$PREVIOUS" ]; then
	case $rc in
	0) say "no regression against $PREVIOUS" ;;
	3) warn "REGRESSION against $PREVIOUS:"; grep '^- REGRESSION' "$USER_HOME/bench/report.md" ;;
	*) warn "nothing was compared against $PREVIOUS" ;;
	esac
	# A figure that was not compared is not a pass: say which.
	grep -E '^- (not compared|left out)' "$USER_HOME/bench/report.md" || true
fi
say "done; report: $USER_HOME/bench/report.md"
