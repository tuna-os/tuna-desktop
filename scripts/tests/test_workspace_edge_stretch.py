#!/usr/bin/env python3
"""The G-WS-EDGE-STRETCH section of the nested GTK proof on a slow runner.

The release's spring-back lasts about 120 ms, while the proof reads the
compositor state every 300 ms. Run the real section against a model of the
strip in which every state read is that far apart: only a frozen animation
clock lets the proof see the spring at all.
"""
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PART = ROOT / "scripts/lib/tuna-gtk-shell-proof-part-3.sh"

# Times are milliseconds. `real` advances 300 ms before each state read; the
# clock file freezes animation time at the first write, plus its value.
HARNESS = r'''set -eu
ARTIFACTS="$1"
CSTATE="$ARTIFACTS/state.json"
TUNA_ANIMATION_CLOCK="$ARTIFACTS/clock"
real=0 base= feedback=false following=false position=0 start= spring=${SPRING:-true}
now() { if [ -n "$base" ]; then echo $((base + $(cat "$TUNA_ANIMATION_CLOCK"))); else echo "$real"; fi; }
publish() {
    jq -n --argjson now "$(now)" --argjson start "${start:-null}" --argjson feedback "$feedback" \
        --argjson following "$following" --argjson at "$position" --argjson manual "$([ -n "$base" ] && echo true || echo false)" '
        (if $start == null then null else ($now - $start) / 121.6 end) as $t |
        {active_workspace: 0, motion_policy: "full", animation_clock_manual: $manual,
         workspace_slide: {edge_feedback: $feedback,
          history: ([{to: 0}] + (if $t != null and $t >= 1 then
            [{gesture: true, motion: "slide", to: 0, duration_ms: 121.6, frames: 8}] else [] end)),
          in_flight: (if $following or ($t != null and $t < 1) then
            {following: $following, from_slot: (if $following then 0 else $at end), to_slot: 0, strip: [0, 1],
             position: (if $following then $at else $at * (1 - $t) * (1 - $t) * (1 - $t) end),
             record: {gesture: true, motion: "slide", to: 0, duration_ms: 121.6}} else null end)}}' >"$CSTATE"
}
cstate() {
    for _ in 1 2 3 4; do
        real=$((real + 300))
        publish
        jq -e "$1" "$CSTATE" >/dev/null && return 0
    done
    return 1
}
anim_clock() { [ -n "$base" ] || base=$real; echo "$1" >"$TUNA_ANIMATION_CLOCK"; publish; }
real_clock() { real=$(now); base=; rm -f "$TUNA_ANIMATION_CLOCK"; cstate '.animation_clock_manual | not'; }
tuna_gsettings_set() { feedback="$3"; }
tuna_gsettings_reset() { feedback=false; }
snapshot_state() { cp "$1" "$2"; }
swipe_at() {
    case "$1" in
        begin) following=true position=0 start= ;;
        update) if "$feedback"; then position=-0.081; fi ;;
        end) following=false; if "$spring"; then start=$(now); else start=; fi ;;
    esac
    cstate true
}
slide_settled() { cstate ".active_workspace == $1 and .workspace_slide.in_flight == null"; }
pass() { echo "pass $1"; }
fail() { echo "fail $*"; exit 1; }
publish
'''


class EdgeStretch(unittest.TestCase):
    def run_section(self, spring):
        source = PART.read_text()
        section = re.search(r'^edge_swipe_home=.*?^pass G-WS-EDGE-STRETCH [^\n]*\n',
                            source, re.MULTILINE | re.DOTALL)
        self.assertIsNotNone(section)
        with tempfile.TemporaryDirectory() as directory:
            return subprocess.run(
                ["bash", "-c", HARNESS + section.group(0)
                 + 'test ! -e "$TUNA_ANIMATION_CLOCK"\n', "edge-stretch", directory],
                capture_output=True, text=True, timeout=60,
                env={"PATH": "/usr/local/bin:/usr/bin:/bin", "SPRING": spring})

    def test_slow_state_reads_still_see_the_spring_back(self):
        proc = self.run_section("true")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(proc.stdout.splitlines(), ["pass G-WS-EDGE-STRETCH"])

    def test_a_release_without_a_spring_back_fails(self):
        proc = self.run_section("false")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertIn("did not start a fresh spring-back", proc.stdout)


if __name__ == "__main__":
    unittest.main()
