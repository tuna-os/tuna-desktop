#!/usr/bin/env python3
"""icon-block.py tells a drawn icon from stray pixels and painted areas."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from PIL import Image

HELPER = Path(__file__).with_name("icon-block.py")
spec = importlib.util.spec_from_file_location("icon_block", HELPER)
icon_block = importlib.util.module_from_spec(spec)
spec.loader.exec_module(icon_block)

MAGENTA = (255, 0, 255)


def screen(*boxes, color=MAGENTA):
    image = Image.new("RGB", (1280, 800), (40, 40, 44))
    for box in boxes:
        image.paste(color, box)
    return image


class IconBlockTests(unittest.TestCase):
    def test_a_search_result_icon_is_seen(self):
        self.assertEqual(icon_block.measure(screen((592, 160, 688, 256))), (96, 96 * 96))
        self.assertTrue(icon_block.matches("icon", 96, 96 * 96))
        self.assertFalse(icon_block.matches("absent", 96, 96 * 96))

    def test_the_largest_of_several_icons_counts(self):
        side, _ = icon_block.measure(screen((10, 10, 42, 42), (592, 160, 688, 256)))
        self.assertEqual(side, 96)

    def test_a_plain_screen_has_no_icon(self):
        self.assertEqual(icon_block.measure(screen()), (0, 0))
        self.assertTrue(icon_block.matches("absent", 0, 0))
        self.assertFalse(icon_block.matches("icon", 0, 0))

    def test_thin_lines_and_whole_areas_are_no_icon(self):
        for box in ((0, 100, 1280, 104), (0, 0, 1280, 800)):
            side, total = icon_block.measure(screen(box))
            self.assertFalse(icon_block.matches("icon", side, total), box)
            self.assertFalse(icon_block.matches("absent", side, total), box)

    def test_the_probe_windows_purple_is_not_magenta(self):
        self.assertEqual(icon_block.measure(screen((0, 0, 96, 96), color=(192, 97, 203))), (0, 0))

    def test_the_command_reports_and_exits_by_the_match(self):
        with tempfile.TemporaryDirectory() as scratch:
            shot = Path(scratch) / "shot.png"
            screen((592, 160, 688, 256)).save(shot)
            for want, status in (("icon", 0), ("absent", 1)):
                run = subprocess.run([sys.executable, HELPER, want, shot], capture_output=True, text=True)
                self.assertEqual(run.returncode, status, run.stderr)
                self.assertIn("96 px", run.stdout)


if __name__ == "__main__":
    unittest.main()
