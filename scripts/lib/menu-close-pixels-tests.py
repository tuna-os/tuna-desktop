#!/usr/bin/env python3
"""tuna-menu-close-pixels.py on synthetic frames (G-TRANSIENT-CLOSE-CLOCK)."""
import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image, ImageDraw

HELPER = Path(__file__).with_name("tuna-menu-close-pixels.py")
SPEC = importlib.util.spec_from_file_location("menu_close_pixels", HELPER)
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)

SIZE = (1280, 800)
TOP = 32
# The menu's window geometry and, around it, the surface with its shadow.
MENU = (290, 38, 990, 458)
SURFACE = (270, 30, 1010, 486)


def background():
    image = Image.new("RGB", SIZE, (40, 70, 120))
    draw = ImageDraw.Draw(image)
    for x in range(0, SIZE[0], 160):
        draw.rectangle((x, 0, x + 79, SIZE[1]), fill=(52, 84, 132))
    draw.rectangle((0, 0, SIZE[0], TOP - 1), fill=(0, 0, 0))
    return image


def menu_surface():
    """The retained surface: a dark menu of light "text" in a soft shadow."""
    width, height = SURFACE[2] - SURFACE[0], SURFACE[3] - SURFACE[1]
    surface = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    draw = ImageDraw.Draw(surface)
    left, top = MENU[0] - SURFACE[0], MENU[1] - SURFACE[1]
    right, bottom = MENU[2] - SURFACE[0], MENU[3] - SURFACE[1]
    draw.rectangle((left - 4, top + 2, right + 3, bottom + 7), fill=(0, 0, 0, 50))
    draw.rectangle((left, top, right - 1, bottom - 1), fill=(56, 56, 60, 255))
    for y in range(top + 20, bottom - 20, 32):
        for x in range(left + 20, right - 20, 28):
            draw.rectangle((x, y, x + 9, y + 11), fill=(240, 240, 240, 255))
    return surface


def frame(alpha=1.0, dy=0.0, scale=1.0):
    """The screen with the menu drawn as the compositor draws its ghost:
    scaled about the top centre and moved, on whole pixels."""
    surface = menu_surface()
    pivot = ((MENU[0] + MENU[2]) / 2, MENU[1])
    x0 = pivot[0] + (SURFACE[0] - pivot[0]) * scale
    y0 = pivot[1] + (SURFACE[1] - pivot[1]) * scale + dy
    x1 = x0 + surface.width * scale
    y1 = y0 + surface.height * scale
    left, top, right, bottom = (int(v + 0.5) for v in (x0, y0, x1, y1))
    surface = surface.resize((right - left, bottom - top), Image.Resampling.BILINEAR)
    surface.putalpha(surface.getchannel("A").point(lambda a: round(a * alpha)))
    screen = background().convert("RGBA")
    screen.alpha_composite(surface, (left, top))
    screen = screen.convert("RGB")
    # The top bar is drawn over nothing the close touches.
    screen.paste(background().crop((0, 0, SIZE[0], TOP)), (0, 0))
    return screen


CLOSE = {"alpha": 0.25, "dy": -4.5, "scale": 0.97}


class Check(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.before = background()
        cls.open = frame()
        cls.closed = background()

    def check(self, middle=None, open_=None, closed=None):
        return MOD.check(
            self.before, open_ or self.open, middle or frame(**CLOSE),
            closed or self.closed, TOP)

    def rejects(self, message, **frames):
        with self.assertRaisesRegex(MOD.Mismatch, message):
            self.check(**frames)

    def test_accepts_gnomes_75_ms_frame(self):
        report = self.check()
        self.assertLess(report["mean"], MOD.MAX_MEAN)
        for name, ratio in report["ratios"].items():
            self.assertLess(ratio, MOD.MAX_RATIO, name)

    def test_ignores_the_top_bar(self):
        closed = background()
        ImageDraw.Draw(closed).rectangle((600, 0, 680, TOP - 1), fill=(255, 255, 255))
        self.check(closed=closed)

    def test_rejects_wrong_opacity(self):
        for alpha in (1.0, 0.5, 0.0):
            with self.subTest(alpha=alpha):
                self.rejects("75 ms", middle=frame(**{**CLOSE, "alpha": alpha}))

    def test_rejects_wrong_position(self):
        for dy in (0.0, 4.5, -12.0):
            with self.subTest(dy=dy):
                self.rejects("75 ms", middle=frame(**{**CLOSE, "dy": dy}))

    def test_rejects_wrong_scale(self):
        for scale in (1.0, 0.94):
            with self.subTest(scale=scale):
                self.rejects("75 ms", middle=frame(**{**CLOSE, "scale": scale}))

    def test_rejects_a_menu_left_at_150_ms(self):
        for alpha in (1.0, 0.25):
            with self.subTest(alpha=alpha):
                self.rejects("150 ms|menu-sized", closed=frame(alpha=alpha))

    def test_rejects_a_menu_not_drawn_at_0_ms(self):
        self.rejects("menu-sized", open_=background())

    def test_command_prints_the_errors_on_pass_and_on_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            paths = [str(Path(directory, name + ".png")) for name in
                     ("before", "open", "good", "closed", "bad")]
            images = (self.before, self.open, frame(**CLOSE), self.closed, frame(alpha=0.5))
            for path, image in zip(paths, images):
                image.save(path)
            before, open_, good, closed, bad = paths
            for middle, status in ((good, 0), (bad, 1)):
                run = subprocess.run(
                    [sys.executable, str(HELPER), "check", before, open_, middle,
                     closed, "--top", str(TOP)],
                    capture_output=True, text=True, check=False)
                self.assertEqual(run.returncode, status, run.stderr)
                self.assertIn("mean error", run.stdout + run.stderr)


class Grab(unittest.TestCase):
    def grab(self, frames, after=None):
        queue = list(frames)

        def shoot(path):
            (queue.pop(0) if len(queue) > 1 else queue[0]).save(path)

        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory, "out.png")
            MOD.grab(out, TOP, after=after, shoot=shoot, timeout=0.5, pause=0.01)
            with Image.open(out) as image:
                return image.convert("RGB")

    def test_waits_past_the_previous_frame_and_for_two_equal_grabs(self):
        old, new = frame(), background()
        got = self.grab([old, old, old, frame(alpha=0.5), new, new], after=old)
        self.assertEqual(got.tobytes(), new.tobytes())

    def test_times_out_when_nothing_repaints(self):
        with self.assertRaisesRegex(MOD.Mismatch, "no repaint"):
            self.grab([frame()], after=frame())


if __name__ == "__main__":
    unittest.main()
