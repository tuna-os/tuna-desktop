#!/usr/bin/env python3
"""tuna-menu-close-pixels.py on synthetic frames (G-TRANSIENT-CLOSE-CLOCK,
G-TRANSIENT-OPEN-CLOCK, G-TRANSIENT-OSD-CLOCK,
G-TRANSIENT-OSD-LEVEL-CLOCK)."""
import importlib.util
import json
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


def windows():
    """The background with a window full of text behind the menu."""
    image = background()
    draw = ImageDraw.Draw(image)
    draw.rectangle((100, 60, 900, 700), fill=(30, 30, 30))
    for y in range(80, 690, 20):
        for x in range(116, 880, 14):
            draw.rectangle((x, y, x + 6, y + 9), fill=(220, 220, 220))
    return image


def frame(alpha=1.0, dy=0.0, scale=1.0, under=background):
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
    screen = under().convert("RGBA")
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

    def test_names_a_background_the_prediction_cannot_use(self):
        # The prediction moves the background with the menu: over a detailed
        # one a correct frame reads as a wrong rise and scale (#3112).
        under = windows()
        with self.assertRaisesRegex(MOD.Mismatch, "background .* is not flat"):
            MOD.check(under, frame(under=windows), frame(**CLOSE, under=windows),
                      under, TOP)
        with self.assertRaisesRegex(MOD.Mismatch, "background .* is not flat"):
            MOD.check_open(under, frame(**OPEN, under=windows),
                           frame(under=windows), TOP)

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
                self.assertIn("75 ms mean error", run.stdout + run.stderr)


def drawn(alpha=1.0, dy=0.0, scale=1.0):
    """The screen with the menu drawn as GTK draws its open: moved and
    scaled on fractions of a pixel, supersampled rather than the helper's
    bilinear warp."""
    n = 4
    surface = menu_surface()
    big = surface.resize((surface.width * n, surface.height * n), Image.Resampling.NEAREST)
    layer = Image.new("RGBA", (SIZE[0] * n, SIZE[1] * n), (0, 0, 0, 0))
    layer.paste(big, (SURFACE[0] * n, SURFACE[1] * n))
    px, py = (MENU[0] + MENU[2]) / 2 * n, MENU[1] * n
    layer = layer.transform(
        layer.size, Image.Transform.AFFINE,
        (1 / scale, 0, px - px / scale, 0, 1 / scale, py - (py + dy * n) / scale),
        Image.Resampling.BILINEAR)
    layer = layer.resize(SIZE, Image.Resampling.BOX)
    layer.putalpha(layer.getchannel("A").point(lambda a: round(a * alpha)))
    screen = background().convert("RGBA")
    screen.alpha_composite(layer)
    screen = screen.convert("RGB")
    screen.paste(background().crop((0, 0, SIZE[0], TOP)), (0, 0))
    return screen


OPEN = {"alpha": 0.75, "dy": -1.5, "scale": 0.99}


class CheckOpen(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.closed = background()
        cls.rest = drawn()

    def check(self, middle=None, rest=None):
        return MOD.check_open(
            self.closed, middle or drawn(**OPEN), rest or self.rest, TOP)

    def rejects(self, message, **frames):
        with self.assertRaisesRegex(MOD.Mismatch, message):
            self.check(**frames)

    def test_accepts_gnomes_75_ms_frame(self):
        for draw in (drawn, frame):
            with self.subTest(draw=draw.__name__):
                report = self.check(middle=draw(**OPEN), rest=draw())
                self.assertIn("mean error", report["summary"])
                for name, ratio in report["ratios"].items():
                    self.assertLess(ratio, MOD.OPEN_MAX_RATIO, name)

    def test_rejects_each_wrong_open(self):
        wrong = {"full opacity": {"alpha": 1.0}, "half opacity": {"alpha": 0.5},
                 "not drawn": {"alpha": 0.0}, "no rise": {"dy": 0.0},
                 "no scale": {"scale": 1.0}}
        for name, change in wrong.items():
            with self.subTest(name):
                self.rejects(f"75 ms.*as near {name}.*mean error",
                             middle=drawn(**{**OPEN, **change}))

    def test_rejects_no_menu_at_150_ms(self):
        self.rejects("menu-sized", rest=background())

    def test_command_prints_the_errors_on_pass_and_on_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            paths = [str(Path(directory, name + ".png")) for name in
                     ("closed", "good", "rest", "bad")]
            images = (self.closed, drawn(**OPEN), self.rest, drawn(alpha=0.5))
            for path, image in zip(paths, images):
                image.save(path)
            closed, good, rest, bad = paths
            for middle, status in ((good, 0), (bad, 1)):
                run = subprocess.run(
                    [sys.executable, str(HELPER), "check-open", closed, middle,
                     rest, "--top", str(TOP)],
                    capture_output=True, text=True, check=False)
                self.assertEqual(run.returncode, status, run.stderr)
                self.assertIn("75 ms mean error", run.stdout + run.stderr)


class CheckGnome(unittest.TestCase):
    """GNOME 51's own capture held to the open and close checks."""

    FRAMES = {
        "panel-menu-open": {0: background, 75: lambda: drawn(**OPEN), 150: drawn},
        "panel-menu-close": {0: frame, 75: lambda: frame(**CLOSE), 150: background},
    }

    def run_on(self, replace=None, missing=None, rest_y=TOP):
        with tempfile.TemporaryDirectory() as directory:
            families = {}
            for name, frames in self.FRAMES.items():
                samples = []
                for ms, draw in frames.items():
                    png = f"transient-{name}-{ms:04d}.png"
                    if png != missing:
                        (replace or {}).get(png, draw)().save(Path(directory, png))
                    samples.append({"t_ms": ms, "png": png, "actors": {
                        "menu": {"position": [263, rest_y]}}})
                families[name] = {"samples": samples}
            Path(directory, "transient-motion.json").write_text(
                json.dumps({"families": families}))
            return subprocess.run(
                [sys.executable, str(HELPER), "check-gnome", directory],
                capture_output=True, text=True, check=False)

    def assert_numbers(self, output):
        for check in ("open", "close"):
            self.assertRegex(
                output, f"GNOME menu {check}: .*75 ms mean error .*error ratios")

    def test_passes_a_matching_capture(self):
        run = self.run_on()
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assert_numbers(run.stdout)

    def test_runs_both_checks_and_reports_the_numbers_of_a_wrong_opacity(self):
        run = self.run_on({
            "transient-panel-menu-open-0075.png":
                lambda: drawn(**{**OPEN, "alpha": 0.5})})
        self.assertEqual(run.returncode, 1, run.stdout + run.stderr)
        self.assertIn("as near half opacity", run.stdout)
        self.assert_numbers(run.stdout)

    def test_names_a_missing_frame_and_still_runs_the_other_check(self):
        run = self.run_on(missing="transient-panel-menu-open-0075.png")
        self.assertEqual(run.returncode, 1, run.stdout + run.stderr)
        self.assertRegex(run.stdout, "GNOME menu open: .*missing frame "
                         "transient-panel-menu-open-0075.png")
        self.assertRegex(run.stdout, "GNOME menu close: .*75 ms mean error")
        self.assertNotIn("Traceback", run.stderr)

    def test_fails_clearly_without_a_capture(self):
        with tempfile.TemporaryDirectory() as directory:
            run = subprocess.run(
                [sys.executable, str(HELPER), "check-gnome", directory],
                capture_output=True, text=True, check=False)
        self.assertEqual(run.returncode, 1)
        self.assertIn("transient-motion.json", run.stderr)
        self.assertNotIn("Traceback", run.stderr)


# The volume OSD's pill near the bottom of the screen.
PILL = (516, 683, 764, 741)


def flat():
    image = Image.new("RGB", SIZE, (53, 132, 228))
    ImageDraw.Draw(image).rectangle((0, 0, SIZE[0], TOP - 1), fill=(0, 0, 0))
    return image


def osd(alpha=1.0, under=flat):
    """The screen with the OSD: a dark pill, a light icon and level bar."""
    image = under()
    pill = image.copy()
    draw = ImageDraw.Draw(pill)
    left, top, right, bottom = PILL
    draw.rounded_rectangle((left, top, right - 1, bottom - 1), 29, fill=(46, 46, 51))
    draw.rectangle((left + 18, top + 13, left + 49, top + 44), fill=(255, 255, 255))
    draw.rectangle((left + 62, top + 26, left + 182, top + 31), fill=(255, 255, 255))
    return Image.blend(image, pill, alpha)


class CheckOsd(unittest.TestCase):
    """The OSD's fade-out 50 ms in: a quarter opaque (ease-out quad)."""

    def check(self, middle=None, full=None, gone=None):
        return MOD.check_osd(
            flat(), full or osd(), middle or osd(0.25), gone or flat(), TOP)

    def rejects(self, message, **frames):
        with self.assertRaisesRegex(MOD.Mismatch, message):
            self.check(**frames)

    def test_accepts_gnomes_50_ms_frame(self):
        report = self.check()
        self.assertLess(report["mean"], MOD.MAX_MEAN)
        self.assertEqual(set(report["ratios"]),
                         {"full opacity", "half opacity", "not drawn"})
        for name, ratio in report["ratios"].items():
            self.assertLess(ratio, MOD.MAX_RATIO, name)

    def test_rejects_each_wrong_opacity(self):
        for alpha, name in ((1.0, "full opacity"), (0.5, "half opacity"),
                            (0.0, "not drawn")):
            with self.subTest(name):
                self.rejects(f"50 ms.*as near {name}.*mean error", middle=osd(alpha))

    def test_rejects_an_osd_left_at_100_ms(self):
        for alpha in (1.0, 0.25):
            with self.subTest(alpha=alpha):
                self.rejects("100 ms|OSD-sized", gone=osd(alpha))

    def test_rejects_no_full_osd(self):
        self.rejects("OSD-sized", full=flat())

    def test_names_a_background_that_is_not_flat(self):
        with self.assertRaisesRegex(MOD.Mismatch,
                                    "background behind the OSD is not flat"):
            MOD.check_osd(windows(), osd(under=windows), osd(0.25, windows),
                          windows(), TOP)

    def test_command_prints_the_errors_on_pass_and_on_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            paths = [str(Path(directory, name + ".png")) for name in
                     ("before", "full", "good", "gone", "bad")]
            images = (flat(), osd(), osd(0.25), flat(), osd(0.5))
            for path, image in zip(paths, images):
                image.save(path)
            before, full, good, gone, bad = paths
            for middle, status in ((good, 0), (bad, 1)):
                run = subprocess.run(
                    [sys.executable, str(HELPER), "check-osd", before, full,
                     middle, gone, "--top", str(TOP)],
                    capture_output=True, text=True, check=False)
                self.assertEqual(run.returncode, status, run.stderr)
                self.assertIn("50 ms mean error", run.stdout + run.stderr)


def level(value, alpha=1.0):
    """The OSD with its level bar at `value`, drawn as `draw_bar_level`:
    round-ended fill over a 10% white track, supersampled."""
    n = 4
    left, top = PILL[0] + 62, PILL[1] + 26
    under = osd()
    ImageDraw.Draw(under).rectangle(
        (left, top, left + 159, top + 5), fill=(46, 46, 51))
    bar = under.crop((left, top, left + 160, top + 6)).resize((160 * n, 6 * n))
    draw = ImageDraw.Draw(bar)
    draw.rounded_rectangle((0, 0, 160 * n - 1, 6 * n - 1), 3 * n, fill=(67, 67, 71))
    end = round((6 + 154 * value) * n)
    draw.rounded_rectangle((0, 0, end - 1, 6 * n - 1), 3 * n, fill=(255, 255, 255))
    under.paste(bar.resize((160, 6), Image.Resampling.BOX), (left, top))
    return Image.blend(flat(), under, alpha)


class CheckLevel(unittest.TestCase):
    """The OSD's level 50 ms into its 100 ms ease-out quad: 75% of the way."""

    def check(self, start=None, middle=None, end=None):
        return MOD.check_level(
            start or level(0.1), middle or level(0.7), end or level(0.9), TOP)

    def rejects(self, message, **frames):
        with self.assertRaisesRegex(MOD.Mismatch, message):
            self.check(**frames)

    def test_accepts_gnomes_50_ms_frame(self):
        report = self.check()
        self.assertAlmostEqual(report["share"], 0.75, delta=0.03)

    def test_rejects_the_start_the_end_and_a_linear_ease(self):
        for value in (0.1, 0.9, 0.5, 0.62, 0.78):
            with self.subTest(value=value):
                self.rejects("50 ms level edge", middle=level(value))

    def test_rejects_a_crossfade_in_place_of_a_moving_edge(self):
        self.rejects("50 ms level edge",
                     middle=Image.blend(level(0.1), level(0.9), 0.75))

    def test_rejects_a_change_too_small_to_tell(self):
        self.rejects("level bar", middle=level(0.45), end=level(0.5),
                     start=level(0.3))
        self.rejects("level bar", end=level(0.1))

    def test_rejects_a_falling_level(self):
        self.rejects("did not rise", start=level(0.9), end=level(0.1))

    def test_rejects_an_osd_that_started_to_hide(self):
        self.rejects("outside the level bar.*did the OSD start to hide",
                     middle=level(0.7, alpha=0.75))
        self.rejects("did the OSD start to hide", end=level(0.9, alpha=0.75))

    def test_command_prints_the_edge_on_pass_and_on_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            paths = [str(Path(directory, name + ".png")) for name in
                     ("start", "good", "end", "bad")]
            images = (level(0.1), level(0.7), level(0.9), level(0.5))
            for path, image in zip(paths, images):
                image.save(path)
            start, good, end, bad = paths
            for middle, status in ((good, 0), (bad, 1)):
                run = subprocess.run(
                    [sys.executable, str(HELPER), "check-level", start, middle,
                     end, "--top", str(TOP)],
                    capture_output=True, text=True, check=False)
                self.assertEqual(run.returncode, status, run.stderr)
                self.assertIn("50 ms level edge", run.stdout + run.stderr)


class Grab(unittest.TestCase):
    def grab(self, frames, after=None, **options):
        queue = list(frames)

        def shoot(path):
            (queue.pop(0) if len(queue) > 1 else queue[0]).save(path)

        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory, "out.png")
            MOD.grab(out, TOP, after=after, shoot=shoot, timeout=0.5, pause=0.01,
                     **options)
            with Image.open(out) as image:
                return image.convert("RGB")

    def test_waits_past_the_previous_frame_and_for_two_equal_grabs(self):
        old, new = frame(), background()
        got = self.grab([old, old, old, frame(alpha=0.5), new, new], after=old)
        self.assertEqual(got.tobytes(), new.tobytes())

    def test_min_changed_sees_a_repaint_as_small_as_an_icons(self):
        old, new = flat(), flat()
        ImageDraw.Draw(new).rectangle((600, 600, 606, 608), fill=(255, 255, 255))
        with self.assertRaisesRegex(MOD.Mismatch, "no repaint"):
            self.grab([new], after=old)
        got = self.grab([new], after=old, min_changed=40)
        self.assertEqual(got.tobytes(), new.tobytes())

    def test_times_out_when_nothing_repaints(self):
        with self.assertRaisesRegex(MOD.Mismatch, "no repaint"):
            self.grab([frame()], after=frame())


if __name__ == "__main__":
    unittest.main()
