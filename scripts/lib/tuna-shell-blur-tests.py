#!/usr/bin/env python3
"""Unit tests for G-SHELL-BLUR-OSK's judge (tuna-shell-blur.py) on synthetic
captures: one-pixel stripes behind a keyboard of opaque keys."""
import importlib.util
import unittest
from pathlib import Path

from PIL import Image

_spec = importlib.util.spec_from_file_location(
    "tuna_shell_blur", Path(__file__).resolve().parent / "tuna-shell-blur.py")
judge = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(judge)

W, H = 640, 240
RECT = [0, 140, 640, 100]
TINT, ALPHA, KEY = 0x2e, 0.8, 0x4d


def frame(background=None):
    """The striped wallpaper, with a keyboard whose background is
    background(x), if any, and whose keys fill its middle."""
    x0, y0, w, h = RECT
    image = Image.new("L", (W, H))
    for x in range(W):
        for y in range(H):
            value = 255 * (x % 2)
            if background and y >= y0:
                key = w // 4 <= x < 3 * w // 4 and x % 40 > 3 and 4 < y - y0 < h - 4
                value = KEY if key else background(x)
            image.putpixel((x, y), value)
    return image


def tinted(backdrop):
    return round(TINT * ALPHA + backdrop * (1 - ALPHA))


def meta(region=True, shown=True):
    layer = {"namespace": "tuna-osk", "rect": RECT,
             "blur_region": [[0, 0, RECT[2], RECT[3]]] if region else None}
    return {"layers": [layer] if shown else []}


BLURRED = frame(lambda x: tinted(127))
TINT_ONLY = frame(lambda x: tinted(255 * (x % 2)))
OPAQUE = frame(lambda x: TINT)
PLAIN = frame()


class OnScreenKeyboard(unittest.TestCase):
    def verdict(self, on=BLURRED, off=OPAQUE, disabled=OPAQUE,
                on_meta=None, off_meta=None, disabled_meta=None):
        return judge.judge_osk(on_meta or meta(), off_meta or meta(region=False),
                               disabled_meta or meta(region=False),
                               on, off, disabled, PLAIN)[0]

    def test_a_blurred_keyboard_that_turns_opaque_passes(self):
        self.assertTrue(self.verdict())

    def test_stripes_seen_through_the_tint_fail(self):
        self.assertFalse(self.verdict(on=TINT_ONLY))

    def test_an_opaque_keyboard_fails(self):
        self.assertFalse(self.verdict(on=OPAQUE))

    def test_a_keyboard_without_a_region_fails(self):
        self.assertFalse(self.verdict(on_meta=meta(region=False)))

    def test_a_region_that_stays_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off_meta=meta()))

    def test_a_keyboard_gone_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off=PLAIN, off_meta=meta(shown=False)))

    def test_a_region_that_stays_with_the_blur_disabled_fails(self):
        self.assertFalse(self.verdict(disabled_meta=meta()))

    def test_a_keyboard_left_translucent_with_the_blur_disabled_fails(self):
        self.assertFalse(self.verdict(disabled=TINT_ONLY))
        self.assertFalse(self.verdict(disabled=BLURRED))

    def test_a_keyboard_gone_with_the_blur_disabled_fails(self):
        self.assertFalse(self.verdict(disabled=PLAIN, disabled_meta=meta(shown=False)))

    def test_a_keyboard_that_never_showed_fails(self):
        self.assertFalse(self.verdict(on=PLAIN, on_meta=meta(shown=False)))

    def test_a_backdrop_too_light_for_white_text_fails(self):
        self.assertFalse(self.verdict(on=frame(lambda x: 150)))


if __name__ == "__main__":
    unittest.main()
