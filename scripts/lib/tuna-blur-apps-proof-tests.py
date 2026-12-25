#!/usr/bin/env python3
"""Static checks of tuna-blur-apps-proof.sh's step order.

The slice runs only in the gtk-shell lane, against a live session, so a
step that compares a frame no earlier step saved is caught here instead.
"""

import re
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("tuna-blur-apps-proof.sh")


class FrameOrder(unittest.TestCase):
    def test_every_compared_frame_was_saved_by_an_earlier_step(self):
        gates = SCRIPT.read_text().split("\nblur_apps_gates() {\n", 1)[1]
        saved, compared = set(), 0
        step = re.compile(
            r"\b(blur_apps_steps|blur_apps_bend|blur_apps_glass_frame)"
            r" ([a-z][\w-]*)(?: ([a-z][\w-]*))?"
        )
        for call, first, second in step.findall(gates):
            if call == "blur_apps_steps":
                saved.add(first)
                continue
            if call == "blur_apps_bend":
                earlier, later = first, second
            else:  # blur_apps_glass_frame STEP [FROM] saves STEP
                saved.add(first)
                earlier, later = second, first
            if not earlier:
                continue
            compared += 1
            self.assertIn(earlier, saved, f"{call} {first} {second}")
            self.assertIn(later, saved, f"{call} {first} {second}")
        self.assertGreater(compared, 0)

    def test_reach_is_set_after_the_applications_glass_pipeline(self):
        text = SCRIPT.read_text()
        chosen = text.index(".applications pipeline pipeline_apps_glass")
        self.assertGreater(text.index("'reach': <200>"), chosen)


if __name__ == "__main__":
    unittest.main()
