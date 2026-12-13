#!/usr/bin/env python3
"""Slow-down paired GNOME 51 motion reference (#493).

The committed normal and slow captures must be the same animation sampled
at the same fractions, and the proof must run the shell at the factor the
reference was captured with. Pure stdlib + motion_pairing, so the check job
can run it without a display.
"""
import hashlib
import json
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import motion_pairing as mp  # noqa: E402

NORMAL = json.loads((ROOT / "tests/gnome-reference/motion-reference.json").read_text())
SLOW = json.loads((ROOT / "tests/gnome-reference/motion-slow-reference.json").read_text())


class SlowdownReference(unittest.TestCase):
    def test_capture_is_the_same_animation_stretched(self):
        self.assertEqual(mp.slow_capture_failures(NORMAL, SLOW), [])
        self.assertEqual(mp.reference_slowdown(NORMAL), 1)
        self.assertEqual(mp.reference_slowdown(SLOW), 2)

    def test_delays_scale_to_the_same_fraction(self):
        self.assertEqual(mp.scaled_delays([0, 25, 62, 125, 187, 250], 2),
                         [0, 50, 124, 250, 374, 500])
        for name in NORMAL["families"]:
            base = NORMAL["families"][name]
            slow = SLOW["families"][name]
            if base["class"] == "instant":
                continue
            self.assertEqual([s["t_ms"] for s in slow["samples"]],
                             mp.scaled_delays([s["t_ms"] for s in base["samples"]], 2),
                             name)

    def test_reference_selection_and_identity(self):
        self.assertEqual(mp.reference_file(ROOT, 1).name, "motion-reference.json")
        self.assertEqual(mp.reference_file(ROOT, 2).name, "motion-slow-reference.json")
        digest = hashlib.sha256(
            (ROOT / "tests/gnome-reference/motion.js").read_bytes()).hexdigest()
        # The slow reference is current; the normal one may predate the
        # slow-down support in motion.js, but both must name a real GNOME 51
        # and the same source link.
        self.assertEqual(SLOW["gnome"]["motion_js_sha256"], digest)
        for reference in (NORMAL, SLOW):
            self.assertIn("51", reference["gnome"]["gnome_shell"])
            self.assertEqual(reference["gnome"]["source"],
                             "https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/51.0/js/ui/windowManager.js")

    def test_mismatch_is_detected(self):
        broken = json.loads(json.dumps(SLOW))
        broken["gnome"]["slowdown"] = 1
        self.assertTrue(mp.slow_capture_failures(NORMAL, broken))
        broken = json.loads(json.dumps(SLOW))
        broken["families"]["map"]["samples"][1]["opacity"] += 0.1
        self.assertTrue(any("map" in f for f in mp.slow_capture_failures(NORMAL, broken)))


if __name__ == "__main__":
    unittest.main()
