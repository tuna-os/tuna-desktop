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


if __name__ == "__main__":
    unittest.main()
