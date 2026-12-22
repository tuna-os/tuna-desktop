#!/usr/bin/env python3
"""Unit tests for tuna-shell-blur.py: G-SHELL-BLUR-PART-STYLES' colours, and
G-SHELL-BLUR-OSK's judge on synthetic captures, one-pixel stripes behind a
keyboard of opaque keys."""
import importlib.util
import re
import unittest
from pathlib import Path

from PIL import Image

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("shell_blur", HERE / "tuna-shell-blur.py")
shell_blur = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shell_blur)

RED, GREEN, GREY = (255, 0, 0), (0, 255, 0), (128, 128, 128)
BLUR_RS = HERE.parent.parent / "crates/shell-gtk/src/blur.rs"


def tint(name):
    """The shell's own colour over the blur, from blur.rs (the parity
    container mounts scripts/lib alone: then the values it held)."""
    if not BLUR_RS.exists():
        return {"PANEL_TINT": ((0, 0, 0), 0.72), "MENU_TINT": ((54, 54, 58), 0.8)}[name]
    rgb, alpha = re.search(
        rf"const {name}: Tint = Tint {{\s*rgb: \[([^\]]*)\],\s*alpha: ([\d.]+),",
        BLUR_RS.read_text()).groups()
    return tuple(int(c, 0) for c in rgb.split(",")), float(alpha)


def over(name, backdrop):
    rgb, alpha = tint(name)
    return tuple(round(c * alpha + b * (1 - alpha)) for c, b in zip(rgb, backdrop))


class PartStyles(unittest.TestCase):
    def verdict(self, panel, popup):
        return shell_blur.part_styles_ok(over("PANEL_TINT", panel), over("MENU_TINT", popup))

    def test_each_parts_own_pipeline_passes_through_the_shells_tints(self):
        self.assertTrue(self.verdict(RED, GREEN))

    def test_one_style_for_both_parts_is_rejected(self):
        self.assertFalse(self.verdict(RED, RED))
        self.assertFalse(self.verdict(GREEN, GREEN))

    def test_an_untinted_part_is_rejected(self):
        self.assertFalse(self.verdict(GREY, GREEN))
        self.assertFalse(self.verdict(RED, GREY))
        self.assertFalse(self.verdict((255, 255, 255), GREEN))
        self.assertFalse(self.verdict(RED, (255, 255, 255)))

    def test_a_missing_capture_is_rejected(self):
        self.assertFalse(shell_blur.part_styles_ok(None, over("MENU_TINT", GREEN)))
        self.assertFalse(shell_blur.part_styles_ok(over("PANEL_TINT", RED), None))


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
        return shell_blur.judge_osk(on_meta or meta(), off_meta or meta(region=False),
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
