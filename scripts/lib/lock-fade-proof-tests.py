#!/usr/bin/env python3
import importlib.util
import io
import unittest
from contextlib import redirect_stdout
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "lock_fade_proof", Path(__file__).with_name("lock-fade-proof.py"))
proof = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proof)


class ManualFadeTests(unittest.TestCase):
    def test_beat_then_ease_out_quad_to_black(self):
        self.assertEqual(proof.alpha(0), 0.0)
        self.assertEqual(proof.alpha(299), 0.0, "the beat")
        self.assertEqual(proof.alpha(300), 0.0, "the fade starts")
        self.assertAlmostEqual(proof.alpha(450), 0.75)
        self.assertEqual(proof.alpha(600), 1.0)
        self.assertEqual(proof.alpha(5000), 1.0)

    def test_the_beat_is_fixed_and_the_fade_adjusted(self):
        self.assertEqual(proof.alpha(299, 0), 0.0, "animations off keep the beat")
        self.assertEqual(proof.alpha(300, 0), 1.0, "then black at once")
        self.assertAlmostEqual(proof.alpha(600, 600), 0.75, "slow-down 2")

    def test_shade_compares_against_black_over_the_landed_screen(self):
        self.assertTrue(proof.shade([40, 41, 10], [160, 165, 40], 0.75)[0])
        self.assertFalse(proof.shade([160, 165, 40], [160, 165, 40], 0.75)[0])
        self.assertTrue(proof.shade([0, 2, 0], [160, 165, 40], 1.0)[0])
        self.assertTrue(proof.shade([160, 165, 40], [161, 163, 40], 0.0)[0])

    def test_cli(self):
        out = io.StringIO()
        with redirect_stdout(out):
            self.assertEqual(proof.main(["alpha", "450"]), 0)
        self.assertEqual(out.getvalue().strip(), "0.7500")
        self.assertEqual(proof.main(["shade", "40 41 10", "160 165 40", "0.75"]), 0)
        with self.assertRaises(SystemExit):
            proof.main(["shade", "160 165 40", "160 165 40", "0.75"])
        with self.assertRaises(SystemExit):
            proof.main(["shade", "3 3 3", "4 4 4", "0.75"])
        # Lit off (opacity 0) is the landed screen however dark it is.
        self.assertEqual(proof.main(["shade", "0 165 0", "0 165 0", "0"]), 0)
        self.assertEqual(proof.main(["shade", "3 3 3", "4 4 4", "0"]), 0)
        with self.assertRaises(SystemExit):
            proof.main(["shade", "40 41 10", "160 165 40", "0"])


if __name__ == "__main__":
    unittest.main()
