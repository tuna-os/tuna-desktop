#!/usr/bin/env python3
"""Unit tests for G-SHELL-BLUR-PART-STYLES' colours (tuna-shell-blur.py)."""
import importlib.util
import re
import unittest
from pathlib import Path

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


if __name__ == "__main__":
    unittest.main()
