#!/usr/bin/env python3
"""Slow-down factor pairing in scripts/lib/motion_pairing.py (#493)."""
import copy
import json
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import motion_pairing as mp  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
REFERENCE = json.loads((ROOT / "tests/gnome-reference/motion-reference.json").read_text())


def replay(reference, stretch=1):
    """What a desktop drawing GNOME's own values would measure, with its
    samples taken `stretch` times as late as the reference's."""
    measured = {}
    for name, family in reference["families"].items():
        if family["class"] == "instant":
            measured[name] = {"instant": True}
            continue
        rows = copy.deepcopy(family["samples"])
        for row in rows:
            row["t_ms"] *= stretch
            if "live_size" in row:  # never stretched beyond its final size (#496)
                row["live_size"] = [min(1.0, v) for v in row["live_size"]]
        measured[name] = {"samples": rows}
    return measured


class Slowdown(unittest.TestCase):
    def test_every_delay_and_duration_scales_and_nothing_else(self):
        original = copy.deepcopy(REFERENCE)
        slow = mp.slowed(REFERENCE, 2)
        self.assertEqual(REFERENCE, original, "the capture itself is left alone")
        self.assertEqual(slow["families"].keys(), original["families"].keys())
        self.assertEqual(slow["tolerance"], original["tolerance"])
        for name, family in original["families"].items():
            for was, now in zip(family["transitions"], slow["families"][name]["transitions"], strict=True):
                self.assertEqual(now, was | {"duration_ms": was["duration_ms"] * 2}, name)
            for was, now in zip(family.get("samples", []), slow["families"][name].get("samples", []), strict=True):
                self.assertEqual(now, was | {"t_ms": was["t_ms"] * 2}, name)

    def test_factor_one_is_the_capture(self):
        self.assertEqual(mp.slowed(REFERENCE, 1), REFERENCE)

    def test_a_desktop_that_scales_its_durations_passes(self):
        _, failures = mp.compare(mp.slowed(REFERENCE, 2), replay(REFERENCE, 2))
        self.assertEqual(failures, [])

    def test_a_desktop_that_ignores_the_factor_fails_every_animated_family(self):
        # At normal speed the effect has the value GNOME reaches at 2t
        # already at t, so it is ahead wherever both captures have a sample.
        slow = mp.slowed(REFERENCE, 2)
        for name, family in REFERENCE["families"].items():
            if family["class"] == "instant":
                continue
            at = {s["t_ms"]: s for s in family["samples"]}
            both = [s for s in slow["families"][name]["samples"] if s["t_ms"] in at]
            slow["families"][name]["samples"] = both
            measured = {name: {"samples": [at[s["t_ms"]] for s in both]}}
            _, failures = mp.compare({"families": {name: slow["families"][name]}}, measured)
            self.assertTrue(failures, name)

    def test_an_instant_effect_stays_instant(self):
        measured = replay(REFERENCE, 2)
        measured["off-map"] = {"instant": False}
        _, failures = mp.compare(mp.slowed(REFERENCE, 2), measured)
        self.assertEqual(len(failures), 1)
        self.assertIn("off-map", failures[0])

    def test_rejects_factors_that_leave_whole_milliseconds(self):
        for bad in (0, -2, 1.5):
            with self.assertRaises(ValueError):
                mp.slowed(REFERENCE, bad)


if __name__ == "__main__":
    unittest.main()
