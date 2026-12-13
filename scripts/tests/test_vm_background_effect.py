#!/usr/bin/env python3
"""Unit tests for background_effect_oracle and vm_background_effect (no VM/display)."""
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))

import background_effect_oracle as oracle  # noqa: E402
import vm_background_effect as vm_blur  # noqa: E402

try:
    from PIL import Image as PilImage  # noqa: F401
    HAVE_PIL = True
except ImportError:
    HAVE_PIL = False


class _StubImage:
    """Minimal PIL-compatible RGB image when Pillow is absent locally."""

    def __init__(self, width, height, pixels=None):
        self.width = width
        self.height = height
        self.size = (width, height)
        self._pixels = pixels if pixels is not None else [(0, 0, 0)] * (width * height)

    def convert(self, mode):
        if mode != "RGB":
            raise ValueError(mode)
        return self

    def load(self):
        return _PixelAccess(self)

    def crop(self, rect):
        x0, y0, x1, y1 = rect
        w, h = x1 - x0, y1 - y0
        cropped = [self._pixels[y * self.width + x] for y in range(y0, y1) for x in range(x0, x1)]
        return _StubImage(w, h, cropped)

    def getdata(self):
        return list(self._pixels)

    def tobytes(self):
        return bytes(channel for pixel in self._pixels for channel in pixel)

    def copy(self):
        return _StubImage(self.width, self.height, list(self._pixels))


class _PixelAccess:
    def __init__(self, image):
        self._image = image

    def __getitem__(self, pos):
        x, y = pos
        return self._image._pixels[y * self._image.width + x]

    def __setitem__(self, pos, value):
        x, y = pos
        self._image._pixels[y * self._image.width + x] = value


def _new_rgb(width, height, fill=(10, 20, 30)):
    if HAVE_PIL:
        from PIL import Image
        return Image.new("RGB", (width, height), fill)
    return _StubImage(width, height, [fill] * (width * height))


def _set_pixel(image, x, y, color):
    if HAVE_PIL:
        image.putpixel((x, y), color)
    else:
        image._pixels[y * image.width + x] = color


def _checkerboard_client():
    image = _new_rgb(oracle.WIDTH, oracle.HEIGHT, (0, 0, 0))
    for y in range(oracle.HEIGHT):
        for x in range(oracle.WIDTH):
            if x < 8 or y < 8 or x >= oracle.WIDTH - 8 or y >= oracle.HEIGHT - 8:
                _set_pixel(image, x, y, (255, 0, 255))
            else:
                _set_pixel(image, x, y, (255, 255, 255) if (x // 4 + y // 4) % 2 else (0, 0, 0))
    return image


def _blurred_client():
    image = _checkerboard_client()
    for y in range(oracle.HEIGHT):
        for x in range(oracle.WIDTH):
            if oracle.inside(x, y):
                _set_pixel(image, x, y, (128, 128, 128))
    return image


def _place_on_screen(client_img, ox=448, oy=288):
    screen = _new_rgb(1280, 800, (32, 48, 64))
    src = client_img.load()
    for y in range(client_img.height):
        for x in range(client_img.width):
            _set_pixel(screen, ox + x, oy + y, src[x, y])
    return screen


def _full_lifetime_images(ox=448, oy=288):
    sharp = _place_on_screen(_checkerboard_client(), ox, oy)
    blurred = _place_on_screen(_blurred_client(), ox, oy)
    on_names = {"on", "remapped", "null-pending", "null-child-cached",
                "destroy-on", "destroy-pending", "destroy-child-cached"}
    return {name: (blurred.copy() if name in on_names else sharp.copy())
            for _, name in oracle.STEPS}


class OracleTests(unittest.TestCase):
    def test_locate_finds_single_unscaled_window(self):
        screen = _place_on_screen(_checkerboard_client(), 448, 288)
        self.assertEqual(oracle.locate(screen), (448, 288, 448 + oracle.WIDTH, 288 + oracle.HEIGHT))

    def test_locate_rejects_missing_or_duplicate_windows(self):
        blank = _new_rgb(1280, 800, (32, 48, 64))
        with self.assertRaisesRegex(AssertionError, "found \\[\\]"):
            oracle.locate(blank)
        double = _place_on_screen(_checkerboard_client(), 40, 40)
        src = _checkerboard_client().load()
        for y in range(oracle.HEIGHT):
            for x in range(oracle.WIDTH):
                _set_pixel(double, 600 + x, 300 + y, src[x, y])
        with self.assertRaisesRegex(AssertionError, "expected one"):
            oracle.locate(double)

    def test_verify_passes_full_pixel_lifetime(self):
        images = _full_lifetime_images()
        rect = oracle.locate(images["off"])
        summary = oracle.verify(images, rect)
        self.assertEqual(summary["outside_region_changed_pixels"], 0)
        self.assertGreater(summary["changed_region_pixels"], 40000)
        self.assertEqual(summary["smoothed_core_pixels"], summary["core_pixels"])
        self.assertTrue(summary["destroy_restores_off"])

    def test_verify_rejects_blur_leaking_outside_or_into_subtract_hole(self):
        for name, (lx, ly) in (("outside", (320, 120)), ("hole", (140, 110))):
            with self.subTest(name=name):
                images = _full_lifetime_images()
                _set_pixel(images["on"], 448 + lx, 288 + ly, (128, 128, 128))
                with self.assertRaisesRegex(AssertionError, "blur leaks outside"):
                    oracle.verify(images, (448, 288, 448 + oracle.WIDTH, 288 + oracle.HEIGHT))

    def test_verify_rejects_early_blur_or_leftover_after_null_and_destroy(self):
        for early in ("on-pending", "on-child-cached", "unmapped",
                      "null-committed", "destroy-enable-pending", "destroy-committed"):
            with self.subTest(step=early):
                images = _full_lifetime_images()
                images[early] = images["on"].copy()
                with self.assertRaisesRegex(AssertionError, f"{early}: output differs from OFF"):
                    oracle.verify(images, (448, 288, 448 + oracle.WIDTH, 288 + oracle.HEIGHT))

    def test_verify_rejects_premature_loss_while_double_buffered(self):
        for cached in ("remapped", "null-pending", "null-child-cached",
                       "destroy-on", "destroy-pending", "destroy-child-cached"):
            with self.subTest(step=cached):
                images = _full_lifetime_images()
                images[cached] = images["off"].copy()
                with self.assertRaisesRegex(AssertionError, f"{cached}: double-buffered effect changed early"):
                    oracle.verify(images, (448, 288, 448 + oracle.WIDTH, 288 + oracle.HEIGHT))


class VmGateTests(unittest.TestCase):
    def test_outside_point_avoids_window_and_corners(self):
        for rect in ([448, 288, 384, 256], [896, 544, 384, 256], [0, 32, 384, 256]):
            pt = vm_blur.outside_point(rect)
            self.assertFalse(vm_blur.inside(pt, rect))
            self.assertGreater(pt[0], 0)
            self.assertGreater(pt[1], 32)

    def _run_with_images(self, images, *, stop_confirmed=True):
        recorded = []
        guest_calls = []
        qmp_events = []
        captured = {}

        class Qmp:
            def cmd(self, name, **kwargs):
                qmp_events.append((name, kwargs))
                return {}

            def keys(self, *names):
                qmp_events.append(("keys", names))

            def frame(self, path):
                stem = Path(path).stem
                Path(path).write_text(stem)
                captured[path] = stem

        class Agent:
            def run(self, action, *args, timeout=30):
                guest_calls.append((action, args))
                if action == "gates-state":
                    return {"fixtures": {}, "scene": {"overview_open": False}}
                if action == "gates-blur":
                    sub = args[0]
                    if sub == "start":
                        return {
                            "initial": {"result": "ready"},
                            "window": {"id": 99, "app_id": "org.tuna.BackgroundEffectProof",
                                       "rect": [448, 288, 384, 256]},
                        }
                    if sub == "step":
                        return {"receipt": {"result": "command-applied", "command": args[2]}, "scene": {}}
                    if sub == "stop":
                        return {"confirmed": stop_confirmed, "scene": {}}
                raise AssertionError(f"unexpected guest call: {action} {args}")

        with tempfile.TemporaryDirectory() as out:
            vm_blur.run(
                Qmp(), Agent(), out,
                lambda gate, ok, detail: recorded.append((gate, ok, detail)),
                sleep=lambda _: None,
                image_loader=lambda path: images[captured[path]],
            )
            receipt_path = Path(out) / "background-effect/receipt.json"
            steps_path = Path(out) / "background-effect/steps.json"
            receipt = json.loads(receipt_path.read_text()) if receipt_path.exists() else None
            self.assertTrue(steps_path.exists())
        return recorded, guest_calls, qmp_events, receipt

    def test_run_records_pass_and_stops_cleanly(self):
        images = _full_lifetime_images()
        recorded, guest_calls, qmp_events, receipt = self._run_with_images(images)
        self.assertEqual(len(recorded), 1)
        self.assertEqual(recorded[0][0], "V-BACKGROUND-EFFECT")
        self.assertTrue(recorded[0][1], recorded[0][2])
        self.assertEqual(receipt["content_rect"], [448, 288, 448 + oracle.WIDTH, 288 + oracle.HEIGHT])
        self.assertEqual(len(receipt["steps"]), len(oracle.STEPS) - 1)
        step_cmds = [args[2] for action, args in guest_calls if action == "gates-blur" and args[0] == "step"]
        self.assertEqual(step_cmds, [op for op, _ in oracle.STEPS[1:]])
        self.assertEqual(guest_calls[-1][0], "gates-blur")
        self.assertEqual(guest_calls[-1][1][0], "stop")
        self.assertTrue(any(name == "input-send-event" for name, _ in qmp_events))

    def test_run_records_oracle_failure_and_still_stops(self):
        images = _full_lifetime_images()
        images["destroy-committed"] = images["on"].copy()
        recorded, guest_calls, _, receipt = self._run_with_images(images)
        self.assertEqual(len(recorded), 1)
        self.assertEqual(recorded[0][0], "V-BACKGROUND-EFFECT")
        self.assertFalse(recorded[0][1])
        self.assertIn("destroy-committed: output differs from OFF", recorded[0][2])
        self.assertIsNone(receipt)
        self.assertEqual(guest_calls[-1][1][0], "stop")

    def test_run_raises_if_stop_unconfirmed(self):
        images = _full_lifetime_images()
        with self.assertRaisesRegex(RuntimeError, "background-effect cleanup unconfirmed"):
            self._run_with_images(images, stop_confirmed=False)


if __name__ == "__main__":
    unittest.main()
