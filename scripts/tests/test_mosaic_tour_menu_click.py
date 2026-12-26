#!/usr/bin/env python3
"""Where G-MOSAIC-TOUR-POINTER clicks in Quick Settings (#3164).

GTK reports a widget's bounds to AT-SPI without its ancestors' CSS padding
and border in some builds, so under the popover everything reads up and left
of where it is drawn; CI's build counts it. The bounds below are sessions'
(1280x800), a live one and CI's; the screen places are read from their
screenshots. Runs the gate's own function with the pointer
stubbed. Needs bash and jq.
"""
import json
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PART = ROOT / "scripts/lib/tuna-gtk-shell-proof-part-3.sh"
POPUP = [866, 32, 414, 208]
OPEN_POPUP = [866, 32, 414, 541]


def node(depth, bounds, name="", role="panel"):
    return {"depth": depth, "bounds": bounds, "name": name, "role": role,
            "showing": True}


def popover(height, grid):
    """The panel, its popover, the contents and the scrolled column."""
    return [
        node(1, [0, 0, 1280, 32], "Top Bar", "frame"),
        node(4, [1232, 0, 48, 32], "System", "button"),
        node(5, [860, 28, 426, height + 57]),
        node(6, [872, 38, 402, height + 38]),
        node(7, [872, 38, 364, height], role="scroll pane"),
        node(8, [872, 38, 364, height]),
        node(10, [872, 88, 364, height - 50]),
        *grid,
    ]


def closed(column_x):
    """Two columns of toggles, Window Layout in the one at column_x."""
    other = 872 if column_x != 872 else 1060
    return popover(158, [
        node(11, [other, 148, 176, 48]),
        node(11, [column_x, 148, 176, 48]),
        node(13, [column_x + 140, 148, 36, 48], "Window Layout Menu",
             "toggle button"),
    ])


def opened():
    """The unfolded menu: a padded box around the header and the rows."""
    return popover(491, [
        node(11, [872, 88, 176, 48]),
        node(11, [1060, 88, 176, 48]),
        node(11, [872, 208, 364, 321]),
        node(12, [872, 208, 364, 321]),
        node(13, [872, 208, 338, 42]),
        node(13, [872, 262, 338, 241]),
        node(15, [872, 429, 338, 37], "Take the Mosaic Tour", "button"),
    ])


def ci_closed():
    """CI's GTK (run 51811473740) does count the popover's padding."""
    return [
        node(1, [0, 0, 1280, 34], "Top Bar", "frame"),
        node(4, [1176, 0, 104, 34], "System", "button"),
        node(5, [1176, 0, 426, 372]),
        node(6, [1207, 29, 402, 348]),
        node(7, [1207, 29, 364, 310], role="scroll pane"),
        node(11, [1395, 291, 176, 48]),
        node(11, [1207, 291, 176, 48]),
        node(13, [1347, 291, 36, 48], "Window Layout Menu", "toggle button"),
    ]


class MenuClick(unittest.TestCase):
    def run_click(self, tree, popup, name, then="", log=""):
        functions = "".join(
            re.search(rf"^{f}\(\) \{{\n.*?^\}}\n", PART.read_text(),
                      re.M | re.S).group(0)
            for f in ("mtp_fail", "mtp_popups", "mtp_recorded_click",
                      "mtp_menu_click"))
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "a11y-G-MOSAIC-TOUR-POINTER-menu.json").write_text(
                json.dumps(tree))
            (Path(tmp) / "state.json").write_text(json.dumps(
                {"layers": [{"namespace": "tuna-panel",
                             "popups": [{"rect": popup}]}]}))
            (Path(tmp) / "log").write_text("")
            script = f"""
set -eu
ARTIFACTS={tmp} CSTATE={tmp}/state.json LOG={tmp}/log ROOT={ROOT} PY=true WID=1
mtp_gate=G-MOSAIC-TOUR-POINTER
a11y_until() {{ :; }}
sleep() {{ :; }}
scrot() {{ :; }}
fail() {{ echo "$1 FAIL: $2" >&2; exit 1; }}
xdotool() {{
    echo "$*"
    case "$*" in *"click 1") printf '%s' '{log}' >>"$LOG" ;; esac
}}
{functions}
mtp_menu_click "{name}"
{then}
"""
            return subprocess.run(["bash", "-c", script], capture_output=True,
                                  text=True, check=False)

    def click(self, tree, popup, name):
        done = self.run_click(tree, popup, name)
        self.assertEqual(done.returncode, 0, done.stderr)
        x, y = re.search(r"mousemove --window 1 (\d+) (\d+) click 1",
                         done.stdout).groups()
        return int(x), int(y)

    def assert_near(self, point, centre):
        self.assertLessEqual(abs(point[0] - centre[0]), 3, (point, centre))
        self.assertLessEqual(abs(point[1] - centre[1]), 3, (point, centre))

    def test_menu_button_in_the_right_column(self):
        self.assert_near(self.click(closed(1060), POPUP, "Window Layout Menu"),
                         (1237, 191))

    def test_menu_button_in_the_left_column(self):
        # Where the failed run had it: reported at x 1012.
        self.assert_near(self.click(closed(872), POPUP, "Window Layout Menu"),
                         (1049, 191))

    def test_row_of_the_unfolded_menu(self):
        # Inset by the popover's padding and by the menu's own.
        self.assert_near(
            self.click(opened(), OPEN_POPUP, "Take the Mosaic Tour"),
            (1073, 479))

    def test_padding_gtk_already_counted_is_not_added_again(self):
        # The button was drawn at x 1031..1067, y 321..369.
        self.assert_near(
            self.click(ci_closed(), [866, 34, 414, 360], "Window Layout Menu"),
            (1049, 345))

    def test_failure_after_a_click_says_what_it_was_aimed_at(self):
        done = self.run_click(closed(1060), POPUP, "Window Layout Menu",
                              then='mtp_fail "no tour item"')
        self.assertEqual(done.returncode, 1, done.stderr)
        for part in ('on "Window Layout Menu": point 1237 191',
                     "popups before [[866,32,414,208]]",
                     'not observed): toggle button "Window Layout Menu"',
                     "no press reached the popover",
                     "G-MOSAIC-TOUR-POINTER FAIL: no tour item"):
            self.assertIn(part, done.stderr)

    def test_failure_shows_the_shells_trace_of_the_press(self):
        trace = "tuna-shell-gtk: qs-trace: press at 1 2 on GtkImage"
        done = self.run_click(closed(1060), POPUP, "Window Layout Menu",
                              then='mtp_fail "no tour item"', log=trace)
        self.assertIn(trace, done.stderr)
        self.assertNotIn("no press reached", done.stderr)


if __name__ == "__main__":
    unittest.main()
