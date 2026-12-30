#!/usr/bin/env python3
"""G-SCROLL-STRIP-SCROLLBAR asks which column has focus, not which window.

The compositor state's top-level `focused` is a window id; the column is
`strip_view_position.focused`. The gate's own jq conditions are run here on
states shaped like the proof's.
"""
import json
import re
import subprocess
import unittest
from pathlib import Path

PROOF = Path(__file__).resolve().parents[1] / "lib" / "tuna-gtk-shell-proof-part-3.sh"


def state(window, column, offset):
    return {
        "focused": window,
        "strip_offset": offset,
        "strip_view": offset,
        "strip_view_position": {"focused": column},
    }


# One per condition, in the gate's order: the drag, Escape, letting go, the
# click on the track. Window 3 is the first column's, window 1 the third's.
FIRST_WINDOW = 3  # the proof's $swipe_first
PASSING = [state(3, 0, 1607.2), state(3, 0, 0), state(1, 2, 1600), state(3, 0, 0)]
FAILING = [state(1, 2, 1607.2), state(1, 2, 0), state(3, 0, 1600), state(1, 2, 0)]


def conditions():
    text = PROOF.read_text()
    end = text.index("pass G-SCROLL-STRIP-SCROLLBAR")
    start = text.rindex("scrollbar_drag() {", 0, end)
    found = re.findall(r'^cstate "([^"]+)"', text[start:end], re.MULTILINE)
    return [c.replace("$swipe_first", str(FIRST_WINDOW)) for c in found]


def holds(condition, value):
    run = subprocess.run(
        ["jq", "-e", condition], input=json.dumps(value), text=True, capture_output=True
    )
    if run.returncode not in (0, 1):
        raise AssertionError(run.stderr)
    return run.returncode == 0


class ScrollbarGate(unittest.TestCase):
    def test_conditions_follow_the_focused_column(self):
        found = conditions()
        self.assertEqual(len(found), len(PASSING))
        for condition, good, bad in zip(found, PASSING, FAILING):
            with self.subTest(condition):
                self.assertTrue(holds(condition, good))
                self.assertFalse(holds(condition, bad))


if __name__ == "__main__":
    unittest.main()
