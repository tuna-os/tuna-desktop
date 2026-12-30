#!/usr/bin/env python3
"""Two gates' own scripts (#3641): tuna-qs-point.py finds a plain button under
either AT-SPI role name (G-QS-EDIT), and G-SCROLL-STRIP-SCROLLBAR compares the
compositor's top-level .focused, a window ID, with no column number."""
import json
import pathlib
import re
import subprocess
import sys
import tempfile
import unittest

LIB = pathlib.Path(__file__).resolve().parents[1] / "lib"


def node(name, role, bounds):
    return {"name": name, "role": role, "showing": True, "bounds": bounds}


def chip(role, x=10):
    return node("Wi-Fi", role, [x, 250, 100, 32])


def point(role, *chips):
    nodes = [node("", "scroll pane", [0, 0, 300, 200]),
             node("Hidden", "label", [10, 220, 60, 20]), *chips]
    state = {"layers": [{"popups": [{"rect": [500, 40, 324, 320]}]}]}
    with tempfile.TemporaryDirectory() as directory:
        dump = pathlib.Path(directory, "dump.json")
        dump.write_text(json.dumps(nodes))
        compositor = pathlib.Path(directory, "state.json")
        compositor.write_text(json.dumps(state))
        return subprocess.run(
            [sys.executable, str(LIB / "tuna-qs-point.py"), str(dump), str(compositor), "Wi-Fi", role],
            capture_output=True, text=True, check=False)


class QsPointTests(unittest.TestCase):
    def test_either_name_of_a_plain_button_gives_the_same_point(self):
        points = set()
        for asked in ("button", "push button"):
            for found in ("button", "push button"):
                result = point(asked, chip(found))
                self.assertEqual(result.returncode, 0, f"{asked} on {found}: {result.stderr}")
                points.add(result.stdout)
        self.assertEqual(len(points), 1, points)

    def test_a_toggle_button_is_not_a_button(self):
        result = point("button", chip("toggle button"))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("0 showing button nodes", result.stderr)

    def test_two_matching_buttons_are_refused(self):
        result = point("button", chip("button"), chip("push button", x=150))
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn("2 showing button nodes", result.stderr)


class ScrollbarGateTests(unittest.TestCase):
    def test_focus_is_compared_with_the_first_window(self):
        proof = (LIB / "tuna-gtk-shell-proof-part-3.sh").read_text()
        block = proof.split("# The workspace indicator is a scrollbar for the strip", 1)[1]
        block = block.split("pass G-SCROLL-STRIP-SCROLLBAR", 1)[0]
        conditions = re.findall(r'^cstate "([^"]*)"', block, re.MULTILINE)
        self.assertEqual(len(conditions), 4, conditions)
        for condition in conditions:
            # Not .strip_view_position.focused, which is a column number.
            self.assertNotRegex(condition, r"(?<![\w.])\.focused [=!<>]+ 0\b")
            self.assertRegex(condition, r"(?<![\w.])\.focused [=!]= \$swipe_first\b")


if __name__ == "__main__":
    unittest.main()
