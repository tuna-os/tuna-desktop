#!/usr/bin/env python3
"""Unit tests for tuna-shell-blur.py: G-SHELL-BLUR-PART-STYLES' colours, and
the judges of G-SHELL-BLUR-OSK and G-SHELL-BLUR-DIALOG on synthetic captures,
one-pixel stripes behind a keyboard of opaque keys and behind a modal
dialog's vignette and card."""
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


SCREEN = [0, 0, W, H]
CARD = [240, 80, 160, 80]
CARD_TINT, CARD_ALPHA = 0x36, 0.8


def dialog_frame(blurred, card=None):
    """The striped wallpaper under a vignette leaving 30% of it, blurred or
    not, with the dialog's card in the middle."""
    x0, y0, w, h = CARD
    image = Image.new("L", (W, H))
    for x in range(W):
        for y in range(H):
            dimmed = 0.3 * (127 if blurred else 255 * (x % 2))
            if x0 <= x < x0 + w and y0 <= y < y0 + h:
                value = CARD_TINT * CARD_ALPHA + dimmed * (1 - CARD_ALPHA) if card is None else card
            else:
                value = dimmed
            image.putpixel((x, y), round(value))
    return image


def dialog_meta(region, shown=True):
    layer = {"namespace": "tuna-run-dialog", "rect": SCREEN, "blur_region": region}
    return {"layers": [layer] if shown else []}


DIALOG_ON, DIALOG_OFF = dialog_frame(True), dialog_frame(False)


class DialogBackdrop(unittest.TestCase):
    def verdict(self, on=DIALOG_ON, off=DIALOG_OFF, on_meta=None, off_meta=None):
        return shell_blur.judge_dialog(on_meta or dialog_meta([SCREEN]),
                                       off_meta or dialog_meta([CARD]), on, off)[0]

    def test_a_blurred_backdrop_that_turns_sharp_passes(self):
        self.assertTrue(self.verdict())

    def test_a_full_region_in_several_rectangles_passes(self):
        halves = [[0, 0, W, 100], [0, 100, W, H - 100]]
        self.assertTrue(self.verdict(on_meta=dialog_meta(halves)))

    def test_a_missing_full_layer_region_fails(self):
        self.assertFalse(self.verdict(on_meta=dialog_meta([CARD])))
        self.assertFalse(self.verdict(on_meta=dialog_meta(None)))

    def test_a_region_that_stays_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off_meta=dialog_meta([SCREEN])))

    def test_a_card_that_loses_its_own_region_fails(self):
        self.assertFalse(self.verdict(off_meta=dialog_meta(None)))

    def test_unsmoothed_stripes_fail(self):
        self.assertFalse(self.verdict(on=DIALOG_OFF))

    def test_stripes_smooth_with_the_switch_off_fail(self):
        self.assertFalse(self.verdict(off=DIALOG_ON))

    def test_a_dialog_gone_in_either_capture_fails(self):
        self.assertFalse(self.verdict(on_meta=dialog_meta(None, shown=False)))
        self.assertFalse(self.verdict(off_meta=dialog_meta(None, shown=False)))

    def test_a_card_too_light_for_white_text_fails(self):
        self.assertFalse(self.verdict(on=dialog_frame(True, card=150)))


if __name__ == "__main__":
    unittest.main()
