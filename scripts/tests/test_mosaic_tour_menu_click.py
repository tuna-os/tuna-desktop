#!/usr/bin/env python3
"""Where G-MOSAIC-TOUR-POINTER clicks in Quick Settings (#3164).

GTK reports a widget's bounds to AT-SPI without its ancestors' CSS padding
and border, so under the popover everything reads up and left of where it is
drawn. The bounds below are a live session's (1280x800); the screen places
are read from its screenshot. Runs the gate's own function with the pointer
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


class MenuClick(unittest.TestCase):
    def click(self, tree, popup, name):
        function = re.search(r"^mtp_menu_click\(\) \{\n.*?^\}\n",
                             PART.read_text(), re.M | re.S).group(0)
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "a11y-G-MOSAIC-TOUR-POINTER-menu.json").write_text(
                json.dumps(tree))
            (Path(tmp) / "state.json").write_text(json.dumps(
                {"layers": [{"namespace": "tuna-panel",
                             "popups": [{"rect": popup}]}]}))
            script = f"""
set -eu
ARTIFACTS={tmp} CSTATE={tmp}/state.json ROOT={ROOT} PY=true WID=1
mtp_gate=G-MOSAIC-TOUR-POINTER
a11y_until() {{ :; }}
sleep() {{ :; }}
mtp_fail() {{ echo "$1" >&2; exit 1; }}
xdotool() {{ echo "$*"; }}
{function}
mtp_menu_click "{name}"
"""
            done = subprocess.run(["bash", "-c", script], capture_output=True,
                                  text=True, check=False)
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


if __name__ == "__main__":
    unittest.main()
