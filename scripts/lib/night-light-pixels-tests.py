#!/usr/bin/env python3
import importlib.util
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True

spec = importlib.util.spec_from_file_location(
    "night_light_pixels", Path(__file__).with_name("tuna-night-light-pixels.py")
)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class MemImage:
    def __init__(self, width, height, fill=(0, 0, 0)):
        self.width = width
        self.height = height
        self.size = (width, height)
        self._pixels = {(x, y): fill for y in range(height) for x in range(width)}

    def putpixel(self, xy, rgb):
        self._pixels[xy] = tuple(rgb[:3])

    def getpixel(self, xy):
        return self._pixels[xy]

    def fill_rect(self, x, y, w, h, rgb):
        for py in range(y, y + h):
            for px in range(x, x + w):
                self.putpixel((px, py), rgb)


class NightLightPixelTests(unittest.TestCase):
    def test_blackbody_table_matches_colord_and_interpolates(self):
        self.assertEqual(module.blackbody_rgb(6500), (1.0, 1.0, 1.0))
        self.assertEqual(module.blackbody_rgb(2700), (1.0, 0.6765, 0.3479))
        self.assertEqual(module.blackbody_rgb(3000), (1.0, 0.7198, 0.4286))
        mid = module.blackbody_rgb(2750)
        self.assertAlmostEqual(mid[1], (0.6765 + 0.6916) / 2, places=6)
        self.assertAlmostEqual(mid[2], (0.3479 + 0.3758) / 2, places=6)

    def make_pair(self, kelvin, *, cursor_untinted=False):
        before = MemImage(16, 8)
        after = MemImage(16, 8)
        regions = [
            {"name": "window", "kind": "window", "rect": [0, 0, 8, 8], "baseline": [143, 63, 208]},
            {"name": "cursor", "kind": "cursor", "rect": [8, 0, 8, 8], "baseline": [224, 27, 36]},
        ]
        for r in regions:
            x, y, w, h = r["rect"]
            rgb = tuple(r["baseline"])
            before.fill_rect(x, y, w, h, rgb)
            if cursor_untinted and r["kind"] == "cursor":
                after_rgb = rgb
            else:
                after_rgb = tuple(round(c) for c in module.transform_rgb(rgb, kelvin))
            after.fill_rect(x, y, w, h, after_rgb)
        return before, after, regions

    def test_2700k_warms_both_window_and_cursor_and_6500k_restores(self):
        before, after, regions = self.make_pair(2700)
        receipt = module.verify_regions(before, after, regions, 2700)
        self.assertEqual(len(receipt["regions"]), 2)
        before_r, restored_r, regions_r = self.make_pair(6500)
        module.verify_regions(before_r, restored_r, regions_r, 6500)

    def test_untinted_cursor_is_rejected(self):
        before, after, regions = self.make_pair(2700, cursor_untinted=True)
        with self.assertRaises(AssertionError):
            module.verify_regions(before, after, regions, 2700)

    def test_screenshot_untinted_passes_and_tinted_screenshot_fails(self):
        before, after, _ = self.make_pair(2700)
        module.verify_untinted(before, before, [0, 0, 8, 8])
        with self.assertRaises(AssertionError):
            module.verify_untinted(before, after, [0, 0, 8, 8])


if __name__ == "__main__":
    unittest.main()
