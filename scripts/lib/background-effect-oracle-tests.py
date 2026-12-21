#!/usr/bin/env python3
"""Unit tests for the ext_background_effect_v1 pixel-lifetime oracle."""
import sys
import unittest
from pathlib import Path
from PIL import Image, ImageFilter

sys.path.insert(0, str(Path(__file__).resolve().parent))
import background_effect_oracle as oracle  # noqa: E402

W, H = oracle.WIDTH, oracle.HEIGHT


def sharp():
    image = Image.new("RGB", (W, H), (255, 0, 255))
    for y in range(8, H - 8):
        for x in range(8, W - 8):
            image.putpixel((x, y), (255, 255, 255) if (x // 4 + y // 4) % 2 else (0, 0, 0))
    return image


def blurred(base):
    out = base.copy()
    region = base.crop((0, 0, 288, 224)).filter(ImageFilter.GaussianBlur(6))
    out.paste(region, (0, 0))
    # Keep the subtracted hole sharp, as the client's region does.
    out.paste(base.crop((128, 96, 160, 128)), (128, 96))
    return out


def timeline(blur_at):
    base = sharp()
    on = blurred(base)
    return {name: (on if name in blur_at else base) for name, _ in oracle.LIFETIME}


ON = {"on", "remapped", "null-pending", "null-child-cached", "destroy-on",
      "destroy-pending", "destroy-child-cached"}


class LifetimeTests(unittest.TestCase):
    def test_passed_result_requires_every_lifetime_assertion(self):
        result = {
            "result": "passed",
            "blur_absent_before_commit": True,
            "blur_present_while_object_lives": True,
            "blur_gone_after_destroy": True,
        }
        self.assertTrue(oracle.verify_result(result))
        for key in ("blur_absent_before_commit", "blur_present_while_object_lives",
                    "blur_gone_after_destroy"):
            with self.subTest(key=key):
                self.assertFalse(oracle.verify_result({**result, key: False}))
        self.assertFalse(oracle.verify_result({**result, "result": "unsupported"}))

    def test_correct_lifetime_passes(self):
        crops = timeline(ON)
        self.assertTrue(oracle.verify_lifetime(crops)["blur_gone_after_destroy"])

    def test_blur_before_commit_rejected(self):
        with self.assertRaisesRegex(AssertionError, "on-pending: blur still present"):
            oracle.verify_lifetime(timeline(ON | {"on-pending"}))

    def test_blur_surviving_destroy_rejected(self):
        with self.assertRaisesRegex(AssertionError, "destroy-committed: blur still present"):
            oracle.verify_lifetime(timeline(ON | {"destroy-committed"}))

    def test_blur_never_appearing_rejected(self):
        with self.assertRaisesRegex(AssertionError, "on: blur missing"):
            oracle.verify_lifetime(timeline(ON - {"on"}))

    def test_early_removal_on_destroy_request_rejected(self):
        with self.assertRaisesRegex(AssertionError, "destroy-pending: blur missing"):
            oracle.verify_lifetime(timeline(ON - {"destroy-pending"}))


if __name__ == "__main__":
    unittest.main()
