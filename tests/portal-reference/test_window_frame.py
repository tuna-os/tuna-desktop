#!/usr/bin/env python3
import unittest

from window_frame import DECOY, SOURCE, check_frame


class WindowFrame(unittest.TestCase):
    def test_accepts_selected_pixels_in_a_padded_rgba_frame(self):
        # Two rows with the decoy color in row padding only, not visible.
        row = bytes((*SOURCE, 255, 0, 0, 0, 255, *DECOY, 0))
        report = check_frame(2, 2, len(row), 4, row * 2)
        self.assertEqual(report["source_samples"], 2)

    def test_rejects_an_unrelated_or_blank_window(self):
        for color in (DECOY, (0, 0, 0)):
            with self.subTest(color=color), self.assertRaisesRegex(ValueError, "wrong window pixels"):
                check_frame(4, 4, 12, 3, bytes(color) * 16)

    def test_rejects_a_frame_containing_both_windows(self):
        row = bytes(SOURCE) * 3 + bytes(DECOY)
        with self.assertRaisesRegex(ValueError, "decoy=4"):
            check_frame(4, 4, 12, 3, row * 4)

    def test_rejects_a_monitor_frame_even_with_the_selected_pixels(self):
        with self.assertRaisesRegex(ValueError, "window-sized frame"):
            check_frame(1280, 800, 3840, 3, bytes(SOURCE) * (1280 * 800))


if __name__ == "__main__":
    unittest.main()
