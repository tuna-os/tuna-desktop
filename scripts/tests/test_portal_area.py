#!/usr/bin/env python3
"""V-PORTAL-INTERACTIVE's picture check rejects anything but the selected area,
and V-PORTAL-PICK-COLOR's anything but the clicked pixel."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
from tuna_portal_area import check_area, check_color, crop, pixel  # noqa: E402

AREA = (30, 20, 160, 80)


def picture(width, height, pixel):
    return width, height, bytes(c for y in range(height) for x in range(width) for c in pixel(x, y))


# A window's edge crosses the area at x = 110.
SCREEN = picture(260, 140, lambda x, y: (53, 132, 228) if x >= 110 else (40, 40, y))


class PortalArea(unittest.TestCase):
    def test_the_selected_area_passes_under_the_uis_frame(self):
        def framed(x, y):
            ax, ay, w, h = AREA
            on_frame = ax <= x < ax + w and ay <= y < ay + h and not (
                ax + 14 <= x < ax + w - 14 and ay + 14 <= y < ay + h - 14)
            return (255, 255, 255) if on_frame else tuple(crop(SCREEN, x, y, 1, 1)[2])

        result = check_area(crop(SCREEN, *AREA), picture(*SCREEN[:2], framed), AREA)
        self.assertEqual(result["selected"], 0)

    def test_another_place_size_or_a_plain_area_fails(self):
        with self.assertRaisesRegex(ValueError, "not the selected area"):
            check_area(crop(SCREEN, 70, 20, 160, 80), SCREEN, AREA)
        with self.assertRaisesRegex(ValueError, "260x140"):
            check_area(SCREEN, SCREEN, AREA)
        plain = picture(260, 140, lambda x, y: (9, 9, 9))
        with self.assertRaisesRegex(ValueError, "too plain"):
            check_area(crop(plain, *AREA), plain, AREA)
        with self.assertRaisesRegex(ValueError, "outside"):
            crop(SCREEN, 200, 20, 160, 80)

    def test_only_the_clicked_pixels_color_passes(self):
        window, beside = pixel(SCREEN, 110, 7), pixel(SCREEN, 109, 7)
        self.assertEqual((window, beside), ((53, 132, 228), (40, 40, 7)))
        picked = tuple(channel / 255 for channel in window)
        check_color(picked, window)
        check_color(picked, (52, 133, 228))
        for wrong in (beside, (51, 132, 228), window[::-1]):
            with self.assertRaisesRegex(ValueError, "the screen has"):
                check_color(picked, wrong)
        for broken in ((), (0.1, 0.2), (0.1, 0.2, 1.5), (float("nan"), 0, 0)):
            with self.assertRaisesRegex(ValueError, "not a color"):
                check_color(broken, window)


if __name__ == "__main__":
    unittest.main()
