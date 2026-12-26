#!/usr/bin/env python3
"""Exercise the real focus proof predicates with captured/boundary timelines.

The GTK/input plumbing is replaced only in this predicate unit test. This
never emits a live proof receipt and does not substitute for the real-key
pixel journey. Late onset must fail as onset, not masquerade as expiration.
"""
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
LIBRARY = ROOT / "scripts/lib/tuna-a11y-focus-proof.sh"


def control(onset=None, expiry=None):
    return {"lit_before": False, "lit_from": onset, "lit_until": expiry}


class FocusPredicates(unittest.TestCase):
    def run_gate(self, label=None, name=None, onset=None, expiry=None):
        fixtures = {
            "default": {"act": control(.09, 3.06), "clock": control()},
            "two": {"act": control(), "clock": control(.136, 2.142)},
            "five": {"act": control(.136, 5.085), "clock": control()},
            "forever": {"act": control(), "clock": control(.136)},
        }
        if label is not None:
            fixtures[label][name] = control(onset, expiry)
        with tempfile.TemporaryDirectory() as directory:
            for key, values in fixtures.items():
                Path(directory, f"focus-ring-{key}.json").write_text(
                    json.dumps({"controls": values}))
            return subprocess.run([
                "/bin/sh", "-c", '''
set -eu
. "$1"
ARTIFACTS="$2" WIDTH=1280 HEIGHT=800 WID=1
xdotool() { :; }
gsettings() { :; }
tuna_gsettings_set() { :; }
tuna_gsettings_reset() { :; }
sleep() { :; }
cstate() { :; }
a11y_focus_timeline() { :; }
a11y_focus_dump() { echo "dump $1"; }
a11y_focus_rect() { echo 0,0,100,28; }
focused() {
    case "$1:$2" in *-two.json:Activities) return 1 ;; esac
}
pass() { :; }
fail() { printf '%s: %s\\n' "$1" "$2"; exit 1; }
a11y_focus_ring_proof
''', "focus-predicate-test", str(LIBRARY), directory],
                text=True, capture_output=True, timeout=10)

    def test_all_original_windows_pass(self):
        result = self.run_gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_captured_970_forever_is_late_not_expired(self):
        result = self.run_gate("forever", "clock", .869, None)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("G-FOCUS-RING: Tab did not light the clock within 0.8 s", result.stdout)
        self.assertNotIn("let the indication clear", result.stdout)
        self.assertIn('"lit_from": 0.869', result.stderr)
        self.assertIn('"lit_until": null', result.stderr)

    def test_captured_867_five_is_late_not_early_expiry(self):
        result = self.run_gate("five", "act", 1.077, 5.411)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("G-FOCUS-RING: Shift+Tab did not light Activities within 0.8 s", result.stdout)
        self.assertNotIn("past the toolkit", result.stdout)

    def test_forever_expiring_still_fails_timeout(self):
        result = self.run_gate("forever", "clock", .136, 3.1)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("G-FOCUS-RING-TIMEOUT: a zero timeout let the indication clear", result.stdout)

    def test_five_expiring_at_toolkit_default_still_fails_timeout(self):
        result = self.run_gate("five", "act", .136, 3.1)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("G-FOCUS-RING-TIMEOUT: a 5 s timeout", result.stdout)

    def test_five_never_expiring_still_fails_timeout(self):
        result = self.run_gate("five", "act", .136, None)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("G-FOCUS-RING-TIMEOUT: a 5 s timeout", result.stdout)

    def test_missing_onset_still_fails(self):
        result = self.run_gate("forever", "clock", None, None)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("G-FOCUS-RING: Tab did not light the clock within 0.8 s", result.stdout)

    def test_exact_onset_limit_passes_and_later_fails(self):
        self.assertEqual(self.run_gate("forever", "clock", .8, None).returncode, 0)
        self.assertNotEqual(self.run_gate("forever", "clock", .801, None).returncode, 0)

    def test_exact_expiry_limits_pass(self):
        for boundary in (4.8, 5.9):
            with self.subTest(boundary=boundary):
                result = self.run_gate("five", "act", .136, boundary)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_outside_expiry_limits_fail(self):
        for boundary in (4.799, 5.901):
            with self.subTest(boundary=boundary):
                self.assertNotEqual(self.run_gate("five", "act", .136, boundary).returncode, 0)



class ShellPid(unittest.TestCase):
    def lookup(self, *names):
        """a11y_shell_pid with one child process named after each of NAMES."""
        with tempfile.TemporaryDirectory() as directory:
            for name in names:
                shutil.copy(shutil.which("sleep"), Path(directory, name))
            return subprocess.run(["/bin/sh", "-c", '''
. "$1"; cd "$2"; shift 2
COMPOSITOR_PID=$$ started=""
for name in "$@"; do "./$name" 20 & started="$started $!"; done
sleep 0.3
found="$(a11y_shell_pid)"; status=$?
kill $started
[ "$status" = 0 ] && [ "$found" = "$!" ]
''', "sh", str(LIBRARY), directory, *names], timeout=15, capture_output=True).returncode == 0

    def test_finds_the_one_shell_under_either_name(self):
        self.assertTrue(self.lookup("tuna-shell-gtk"))
        # nixpkgs' wrapper runs the program as .NAME-wrapped (#1365).
        self.assertTrue(self.lookup(".tuna-shell-gtk-wrapped"))

    def test_refuses_no_shell_two_shells_or_another_program(self):
        for names in ((), ("tuna-shell-gtk", "tuna-shell-gtk"), ("tuna-shell-host",),
                      ("xtuna-shell-gtk",)):
            with self.subTest(names=names):
                self.assertFalse(self.lookup(*names))


spec = importlib.util.spec_from_file_location(
    "high_contrast_check", ROOT / "scripts/lib/tuna-high-contrast-check.py")
CHECK = importlib.util.module_from_spec(spec)
spec.loader.exec_module(CHECK)


def grey(value):
    return (value, value, value)


class HighContrastFrames(unittest.TestCase):
    """G-A11Y-HIGH-CONTRAST's frame check on drawn-up frames."""
    RECT = [20, 20, 38, 38]

    def button(self, menu, fill, outline=None):
        def pixel(x, y):
            if not (20 <= x < 58 and 20 <= y < 58):
                return grey(menu)
            return grey(outline if outline is not None and y == 20 else fill)
        return pixel

    def control(self, off=None, on=None, again=None):
        off = off or self.button(55, 72)
        return CHECK.control_problem(off, on or self.button(26, 72, 145), again or off, self.RECT)

    def test_an_outline_on_a_darker_menu_that_goes_away_passes(self):
        self.assertIsNone(self.control())

    def test_a_setting_without_pixels_fails(self):
        self.assertIn("no outline", self.control(on=self.button(55, 72)))
        self.assertIn("did not darken", self.control(on=self.button(55, 72, 145)))

    def test_a_look_that_stays_or_was_there_before_fails(self):
        self.assertIn("did not return", self.control(again=self.button(26, 72, 145)))
        self.assertIn("outlined with high contrast off", self.control(off=self.button(55, 72, 145)))
        self.assertIn("no button", self.control(off=self.button(55, 55)))

    def test_a_button_that_high_contrast_moves_is_read_where_it_went(self):
        def button(menu, fill, top, outline=None):
            def pixel(x, y):
                if not (20 <= x < 58 and top <= y < top + 38):
                    return grey(menu)
                return grey(outline if outline is not None and y == top else fill)
            return pixel
        # The wider high-contrast menu puts Lock Screen 4 rows higher (#2980).
        off, on = button(55, 72, 20), button(26, 72, 16, 145)
        moved = [20, 16, 38, 38]
        self.assertIsNone(CHECK.control_problem(off, on, off, self.RECT, moved))
        self.assertIn("did not darken", CHECK.control_problem(off, on, off, self.RECT))

    def text(self, on, again=None):
        def label(card, ink):
            return lambda x, y: grey(ink if 30 <= x < 34 else card)
        off = label(55, 196)
        return CHECK.text_problem(off, label(*on), label(*again) if again else off, self.RECT)

    def test_text_must_gain_contrast_on_a_darker_card_and_lose_it_again(self):
        self.assertIsNone(self.text((26, 255)))
        self.assertIn("did not darken", self.text((55, 255)))
        self.assertIn("did not gain", self.text((26, 180)))
        self.assertIn("did not return", self.text((26, 255), (26, 255)))

    def dash(self, fill, edge=None):
        """A dash whose top edge is at y=20 on a #222226 backdrop."""
        def pixel(x, y):
            if y < 20:
                return grey(35)
            return grey(edge if edge is not None and y < 22 else fill)
        return pixel

    def test_the_dash_must_gain_an_edge_and_lose_it_again(self):
        def check(off=None, on=None, again=None):
            off = off or self.dash(56)
            return CHECK.dash_problem(off, on or self.dash(37, 124), again or off, [10, 20, 60, 90])

        self.assertIsNone(check())
        self.assertIn("no outline", check(on=self.dash(37)))
        self.assertIn("outlined with high contrast off", check(off=self.dash(56, 124)))
        self.assertIn("did not return", check(again=self.dash(37, 124)))

    def test_the_dash_is_placed_by_its_layer(self):
        dash = {"namespace": "tuna-shell-dash", "rect": [400, 700, 480, 90]}
        panel = {"namespace": "tuna-shell-panel", "rect": [0, 0, 1280, 32]}
        self.assertEqual(CHECK.dash_rect({"layers": [panel, dash]}), [400, 700, 480, 90])
        for layers in ([panel], [dash, dash]):
            with self.assertRaisesRegex(ValueError, "dash layers"):
                CHECK.dash_rect({"layers": layers})

    def test_popover_bounds_are_placed_by_the_compositors_popup(self):
        pane = {"role": "scroll pane", "showing": True, "bounds": [24, 24, 364, 400]}
        button = {"role": "button", "name": "Settings", "showing": True, "bounds": [74, 24, 38, 38]}
        state = {"layers": [{"popups": []}, {"popups": [{"rect": [880, 38, 400, 436]}]}]}
        rect = CHECK.bounds([pane, button], "Settings", ("button",))
        self.assertEqual(CHECK.in_popup([pane, button], state, rect), [948, 56, 38, 38])
        with self.assertRaisesRegex(ValueError, "0 open popups"):
            CHECK.in_popup([pane, button], {"layers": []}, rect)
        with self.assertRaisesRegex(ValueError, "0 showing nodes"):
            CHECK.bounds([pane], "Settings")


class HighContrastGate(unittest.TestCase):
    def run_gate(self, failing=""):
        """The gate with its plumbing replaced: what it did, in order."""
        with tempfile.TemporaryDirectory() as directory:
            return subprocess.run(["/bin/sh", "-c", '''
set -eu
. "$1"
ARTIFACTS="$2" ROOT=/r PY=check CSTATE=/dev/null WIDTH=1280 HEIGHT=800 WID=1 FAILING="$3"
check() { echo "check $2"; mode=$2; shift 2; for path; do echo "arg ${path##*/}"; done; [ "$mode" != "$FAILING" ]; }
xdotool() { echo "xdotool $*"; }
scrot() { echo "scrot ${2##*/}" >&3; }
tuna_gsettings_set() { echo "set $2 $3"; }
tuna_gsettings_reset() { echo "reset $2"; }
sleep() { :; }
cstate() { :; }
a11y_layer() { :; }
a11y_focus_dump() { echo "dump $1"; }
a11y_shell_pid() { echo 7; }
pass() { echo "PASS $1"; }
fail() { echo "FAIL $1"; exit 1; }
a11y_high_contrast_proof 3>&1 2>&1
''', "sh", str(LIBRARY), directory, failing], text=True, capture_output=True, timeout=10)

    def test_frames_bracket_the_live_key_and_all_is_restored(self):
        result = self.run_gate()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        lines = result.stdout.splitlines()
        for surface in ("qs", "dialog", "overview"):
            steps = [line for line in lines if not line.startswith("dump ")]
            start = steps.index(f"scrot high-contrast-{surface}-off.png")
            self.assertEqual(steps[start:start + 5], [
                f"scrot high-contrast-{surface}-off.png", "set high-contrast true",
                f"scrot high-contrast-{surface}-on.png", "reset high-contrast",
                f"scrot high-contrast-{surface}-again.png"])
        # The open menu is dumped again while the key is on, and both dumps
        # and states reach the check.
        on = lines.index("set high-contrast true")
        self.assertLess(on, lines.index("dump high-contrast-qs-on"))
        self.assertLess(lines.index("dump high-contrast-qs-on"), lines.index("reset high-contrast", on))
        start = lines.index("check controls")
        self.assertEqual(lines[start + 1:start + 5], [
            "arg a11y-focus-high-contrast-qs.json", "arg high-contrast-qs-state.json",
            "arg a11y-focus-high-contrast-qs-on.json", "arg high-contrast-qs-on-state.json"])
        self.assertEqual(lines.count("xdotool key Escape"), 2)
        # A real key opens the overview, and closes it after its frames.
        self.assertEqual(lines.count("xdotool key Super_L"), 2)
        opened = lines.index("xdotool key Super_L")
        self.assertLess(opened, lines.index("scrot high-contrast-overview-off.png"))
        self.assertEqual(lines[-1], "PASS G-A11Y-HIGH-CONTRAST")

    def test_either_frame_check_fails_the_gate(self):
        for mode in ("controls", "text", "dash"):
            with self.subTest(mode=mode):
                result = self.run_gate(mode)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("FAIL G-A11Y-HIGH-CONTRAST", result.stdout)
                self.assertNotIn("PASS", result.stdout)

    def test_both_runs_call_it_before_the_restart_and_not_installed(self):
        for script in ("scripts/tuna-gtk-shell-proof", "scripts/lib/tuna-gtk-shell-proof-part-4.sh"):
            with self.subTest(script=script):
                text = (ROOT / script).read_text()
                gate = text.index('if [ "$INSTALLED_PACKAGE" = 0 ]; then a11y_high_contrast_proof; fi')
                self.assertLess(gate, text.index("then a11y_menu_restart_proof; fi"))


class TextSizeGate(unittest.TestCase):
    def run_gate(self, large):
        """The gate around a dump tool that, like the real one, prints its
        node count on stdout; the hint is `large` high at text 1.5."""
        with tempfile.TemporaryDirectory() as directory:
            return subprocess.run(["/bin/sh", "-c", '''
set -eu
. "$1"
ARTIFACTS="$2" ROOT=/r PY=dump LARGE="$3" RUN_DIALOG_LAYER=x
dump() {
    height=15 nodes=32
    case "$3" in *-large.json) height="$LARGE" nodes=37 ;; esac
    echo "[{\\"name\\":\\"Press ESC to close\\",\\"showing\\":true,\\"bounds\\":[0,0,352,$height]}]" >"$3"
    echo "tuna-a11y-dump: $nodes nodes from $2"
}
xdotool() { :; }
scrot() { :; }
tuna_gsettings_set() { :; }
tuna_gsettings_reset() { :; }
sleep() { :; }
cstate() { :; }
a11y_layer() { :; }
a11y_shell_pid() { echo 7; }
pass() { echo "PASS $1 $2"; }
fail() { echo "FAIL $1 $2"; exit 1; }
a11y_text_size_proof
''', "sh", str(LIBRARY), directory, str(large)], text=True, capture_output=True, timeout=10)

    def test_text_that_grows_passes(self):
        result = self.run_gate(22)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("(352 15 to 352 22)", result.stdout)

    def test_text_that_stays_fails(self):
        result = self.run_gate(15)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("did not grow at 1.5 (352 15 then 352 15)", result.stdout)


if __name__ == "__main__":
    unittest.main()
