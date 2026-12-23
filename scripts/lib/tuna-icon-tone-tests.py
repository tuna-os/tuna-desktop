#!/usr/bin/env python3
"""Tests for tuna-icon-tone.py."""
import importlib.util
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("tuna_icon_tone", Path(__file__).with_name("tuna-icon-tone.py"))
tone = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tone)

WHITE, BLACK = (255, 255, 255), (0, 0, 0)
# libadwaita's standalone colours on a dark background.
WARNING, ERROR = (255, 194, 82), (255, 147, 140)
# Blue `accent` on dark: libadwaita 1.6 and later, then 1.5.
ACCENTS = (129, 208, 255), (120, 174, 237)
# A quick toggle's fill, off.
FILL = (72, 72, 75)


def problem(description, icon, expected):
    node = {"role": "button", "name": "Tone", "showing": True,
            "description": description, "bounds": [10, 0, 80, 32]}
    return tone.problem([node], lambda _box: [BLACK] * 500 + [WHITE] * 60 + icon, "Tone", expected)


class IconTone(unittest.TestCase):
    def test_colour_and_description_must_both_match(self):
        self.assertIsNone(problem("", [WHITE] * 40, "normal"))
        self.assertIsNone(problem("Tuna extension sample, warning", [WARNING] * 40, "warning"))
        self.assertIsNone(problem("error", [ERROR] * 40, "error"))

    def test_either_one_alone_is_refused(self):
        self.assertIsNotNone(problem("warning", [WHITE] * 40, "warning"))
        self.assertIsNotNone(problem("error", [WARNING] * 40, "error"))
        self.assertIsNotNone(problem("", [ERROR] * 40, "error"))
        self.assertIsNotNone(problem("", [ERROR] * 40, "normal"))

    def test_a_missing_button_is_refused(self):
        self.assertIsNotNone(tone.problem([], lambda _box: [], "Tone", "normal"))

    def test_accent_is_blue(self):
        for accent in ACCENTS:
            self.assertIsNone(problem("Tuna extension sample, accent", [accent] * 40, "accent"))
            self.assertIsNotNone(problem("", [accent] * 40, "accent"))
            self.assertIsNotNone(problem("", [accent] * 40, "normal"))
            self.assertIsNotNone(problem("error", [accent] * 40, "error"))
        for other in (WHITE, WARNING, ERROR, (143, 240, 164)):
            self.assertIsNotNone(problem("accent", [other] * 40, "accent"), other)

    def test_a_panel_menu_is_read_from_its_outer_button(self):
        # GtkMenuButton: a described button around a same-named menu.
        outer = {"role": "push button", "name": "Tone menu", "showing": True,
                 "description": "accent", "bounds": [10, 0, 80, 32]}
        inner = {**outer, "role": "menu", "description": ""}

        def pixels(_box):
            return [BLACK] * 500 + [ACCENTS[0]] * 40

        self.assertIsNone(tone.problem([outer, inner], pixels, "Tone menu", "accent"))
        self.assertIsNotNone(tone.problem([inner], pixels, "Tone menu", "accent"))


class ToggleTone(unittest.TestCase):
    # The popup's card on screen, and its content 18 px inside it, which the
    # accessible tree places relative to the popover.
    STATE = {"layers": [{"popups": []}, {"popups": [{"rect": [880, 38, 400, 500]}]}]}

    def problem(self, state="off", checked=False, icon=ACCENTS[0], description="accent",
                compositor=None, bounds=(24, 300, 170, 48)):
        nodes = [{"role": "scroll pane", "name": "", "showing": True, "bounds": [18, 18, 364, 464]},
                 {"role": "toggle button", "name": "Tone toggle", "showing": True,
                  "checked": checked, "description": description, "bounds": list(bounds)}]
        self.boxes = []

        def pixels(box):
            self.boxes.append(box)
            return [FILL] * 500 + [WHITE] * 60 + [icon] * 40

        return tone.toggle_problem(nodes, pixels, "Tone toggle", "accent", state,
                                   self.STATE if compositor is None else compositor)

    def test_an_unchecked_toggle_is_read_where_the_compositor_put_it(self):
        self.assertIsNone(self.problem())
        self.assertEqual(self.boxes, [(904, 338, 1074, 386)])

    def test_an_unchecked_toggle_needs_colour_and_description(self):
        self.assertIsNotNone(self.problem(icon=WHITE))
        self.assertIsNotNone(self.problem(icon=WARNING))
        self.assertIsNotNone(self.problem(description=""))

    def test_a_checked_toggle_needs_only_its_description(self):
        self.assertIsNone(self.problem("on", True, icon=WHITE))
        self.assertEqual(self.boxes, [])
        self.assertIsNotNone(self.problem("on", True, icon=WHITE, description=""))

    def test_the_checked_state_must_match(self):
        self.assertIsNotNone(self.problem("off", True))
        self.assertIsNotNone(self.problem("on", False))

    def test_a_toggle_that_cannot_be_placed_is_refused(self):
        self.assertIsNotNone(self.problem(compositor={"layers": []}))
        self.assertIsNotNone(self.problem(compositor={"layers": self.STATE["layers"] * 2}))
        # Scrolled out of the pane: those pixels are not the toggle's.
        self.assertIsNotNone(self.problem(bounds=(24, 470, 170, 48)))


if __name__ == "__main__":
    unittest.main()
