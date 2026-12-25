#!/usr/bin/env python3
"""Unit tests for runa/parity: what it reports, and what it needs before it starts. Needs Pillow."""
import contextlib
import importlib.machinery
import importlib.util
import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from PIL import Image

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).resolve().parents[2] / "runa/parity"
loader = importlib.machinery.SourceFileLoader("runa_parity", str(SCRIPT))
spec = importlib.util.spec_from_loader("runa_parity", loader)
parity = importlib.util.module_from_spec(spec)
loader.exec_module(parity)


class Reports(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dir = Path(directory.name)
        self.out = self.dir / "out"
        for side in ("gtk", "runa"):
            (self.out / side).mkdir(parents=True)
            self.shot(side, "same", "black")
        self.shot("gtk", "other", "black")
        self.shot("runa", "other", "white")
        for binary in ("tuna-compositor", "runa-tuna"):
            (self.dir / binary).touch()

    def shot(self, side, state, color):
        Image.new("RGB", (20, 10), color).save(self.out / side / f"{state}.png")

    def run_parity(self, *elements, options=("--score-only", "--check"), missing=()):
        """The exit status, what went to stderr and what is in failures.txt."""
        crops = {"gtk": "0,0,20,10", "runa": "0,0,20,10"}
        elements = [(name, state, crops, most) for name, state, most in elements]
        argv = ["parity", str(self.dir), str(self.dir / "runa-tuna"), "--out", str(self.out), *options]
        errors = io.StringIO()
        with mock.patch.object(parity, "elements", lambda: elements), \
                mock.patch.object(parity, "missing_settings", lambda: list(missing)), \
                mock.patch.object(sys, "argv", argv), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(errors):
            status = parity.main()
        return status, errors.getvalue(), (self.out / "failures.txt").read_text()

    def test_an_exceeded_limit_is_in_the_file_and_on_stderr(self):
        status, errors, saved = self.run_parity(("bar", "other", 3.0), ("dash", "same", 0.0))
        self.assertTrue(status)
        self.assertEqual(saved, "bar is 100.0% off, 3.0% allowed\n")
        self.assertEqual(errors, "parity: bar is 100.0% off, 3.0% allowed\n")

    def test_scale_2_has_limits_of_its_own_for_the_elements_named_there(self):
        (self.dir / "parity-2x.tsv").write_text("# why\nbar\t100.0\n")
        elements = (("bar", "other", 3.0), ("dash", "other", 3.0))
        with mock.patch.object(parity, "RUNA", self.dir):
            _, _, saved = self.run_parity(*elements, options=("--score-only", "--check", "--scale", "2"))
            self.assertEqual([line.split()[0] for line in saved.splitlines()], ["dash"])
            _, _, saved = self.run_parity(*elements)
            self.assertEqual([line.split()[0] for line in saved.splitlines()], ["bar", "dash"])

    def test_the_scale_2_limits_name_elements_of_parity_tsv(self):
        names = {name for name, *_ in parity.elements()}
        self.assertLessEqual(set(parity.limits_at_scale(2)), names)
        self.assertEqual(parity.limits_at_scale(1), {})

    def test_a_crop_holding_one_with_a_scale_2_limit_has_one_too(self):
        """Or its own limit keeps the inner one from using what it was given."""
        def box(crop):
            x, y, w, h = map(int, crop.split(","))
            return x, y, x + w, y + h

        def holds(outer, inner):
            return all(o <= i for o, i in zip(outer[:2], inner[:2])) and \
                all(o >= i for o, i in zip(outer[2:], inner[2:]))

        crops = {name: (state, box(crop["gtk"])) for name, state, crop, _ in parity.elements()}
        own = parity.limits_at_scale(2)
        holding = {name for name, (state, outer) in crops.items() for inner in own
                   if state == crops[inner][0] and holds(outer, crops[inner][1])}
        self.assertLessEqual(holding, set(own))

    def test_the_file_is_empty_without_failures(self):
        (self.out / "failures.txt").write_text("from an earlier run\n")
        status, errors, saved = self.run_parity(("dash", "same", 0.0))
        self.assertEqual((status, errors, saved), (False, "", ""))

    def test_a_missing_screenshot_does_not_hide_the_other_elements(self):
        status, _, saved = self.run_parity(("lock", "never-taken", 1.0), ("bar", "other", 3.0))
        self.assertTrue(status)
        lock, bar = saved.splitlines()
        self.assertTrue(lock.startswith("lock: "), lock)
        self.assertEqual(bar, "bar is 100.0% off, 3.0% allowed")

    def test_missed_waits_and_exceptions_are_in_the_file(self):
        class Capture:
            def __init__(self, name, *_, welcome=False, scale=1):
                self.name, self.failures = name, [f"{name}: locked"]

            def __enter__(self):
                return self

            def __exit__(self, *_):
                pass

            def states(self):
                if self.name == "runa":
                    raise RuntimeError("no display")

        with mock.patch.object(parity, "Capture", Capture), \
                mock.patch.object(parity, "python_with_gtk", lambda: "python3"), \
                self.welcome_pass(0):
            status, _, saved = self.run_parity(("dash", "same", 0.0), options=())
        self.assertTrue(status)
        self.assertEqual(sorted(saved.splitlines()), ["gtk: locked", "runa: locked", "runa: no display"])

    def welcome_pass(self, status, *lines):
        """Stands in for the second process, which takes the pictures of the welcome."""
        real = parity.subprocess.run

        def run(argv, **options):
            if "--welcome" not in argv:
                return real(argv, **options)
            if lines:
                (self.out / "failures.txt").write_text("".join(f"{line}\n" for line in lines))
            return mock.Mock(returncode=status)

        return mock.patch.object(parity.subprocess, "run", run)

    def test_what_failed_in_the_welcome_pass_is_in_the_file(self):
        class Capture:
            failures = []

            def __init__(self, *_, **__):
                pass

            def __enter__(self):
                return self

            def __exit__(self, *_):
                pass

            def states(self):
                pass

        (self.out / "failures.txt").write_text("from an earlier run\n")
        with mock.patch.object(parity, "Capture", Capture), \
                mock.patch.object(parity, "python_with_gtk", lambda: "python3"):
            with self.welcome_pass(1, "runa: no display"):
                status, _, saved = self.run_parity(("dash", "same", 0.0), options=())
            self.assertTrue(status)
            self.assertEqual(saved.splitlines(),
                             ["runa: no display", "there are no pictures of the welcome"])
            (self.out / "failures.txt").write_text("from an earlier run\n")
            with self.welcome_pass(1):
                status, _, saved = self.run_parity(("dash", "same", 0.0), options=())
            self.assertEqual(saved, "there are no pictures of the welcome\n")

    def test_the_welcome_pass_writes_its_failures_for_the_first(self):
        class Capture:
            def __init__(self, name, *_, **__):
                self.name, self.failures = name, []

            def __enter__(self):
                return self

            def __exit__(self, *_):
                pass

            def shot(self, *_):
                self.failures.append(f"{self.name}: not there")
                raise RuntimeError("gone")

        with mock.patch.object(parity, "Capture", Capture), \
                mock.patch.object(parity, "python_with_gtk", lambda: "python3"):
            status, _, saved = self.run_parity(options=("--welcome",))
        self.assertTrue(status)
        self.assertEqual(sorted(saved.splitlines()),
                         ["gtk: gone", "gtk: not there", "runa: gone", "runa: not there"])

    def test_a_grid_without_a_folder_is_in_the_file(self):
        real = parity.Capture

        class Capture:
            scale = 2

            def __init__(self, name, _, out, *__, **___):
                self.name, self.out, self.failures = name, out, []

            def __enter__(self):
                return self

            def __exit__(self, *_):
                pass

            def park(self):
                pass

            def shot(self, state, *_):
                Image.new("RGB", (2560, 1600), "black").save(self.out / f"{state}.png")

            def states(self):
                real.folder(self)

        with mock.patch.object(parity, "Capture", Capture), \
                mock.patch.object(parity, "python_with_gtk", lambda: "python3"), \
                self.welcome_pass(0):
            status, _, saved = self.run_parity(("dash", "same", 0.0), options=())
        self.assertTrue(status)
        self.assertEqual(sorted(saved.splitlines()),
                         [f"{side}: there is no folder in the grid" for side in ("gtk", "runa")])

    def test_without_a_needed_setting_it_does_not_start(self):
        def start(*_):
            self.fail("it started a session")

        with mock.patch.object(parity, "Capture", start):
            status, errors, saved = self.run_parity(options=(), missing=["org.example key"])
        self.assertTrue(status)
        self.assertIn("org.example key is not installed", saved)
        self.assertIn(saved.strip(), errors)


class Scale(unittest.TestCase):
    """Points and crops are logical; the pointer and the screenshots are in physical pixels."""

    def test_the_pointer_goes_to_the_same_logical_place(self):
        self.assertEqual(parity.physical((640, 16), 1), (640, 16))
        self.assertEqual(parity.physical((640, 16), 2), (1280, 32))

    def test_crops_cover_the_same_logical_place(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            (out / "gtk").mkdir()
            shot = Image.new("RGB", (40, 20), "black")
            shot.paste((255, 255, 255), (4, 2, 24, 12))
            shot.save(out / "gtk/state.png")
            parity.cut(out, "element", "state", {"gtk": "2,1,10,5"}, 2)
            with Image.open(out / "crops/gtk/element.png") as crop:
                self.assertEqual((crop.size, crop.getextrema()), ((20, 10), ((255, 255),) * 3))

    def test_the_welcome_pass_keeps_the_scale(self):
        ran = []

        def run(argv, **_):
            ran.append(argv)
            return mock.Mock(returncode=0, stdout="")

        class Capture:
            def __init__(self, *_, scale, **__):
                self.failures = [] if scale == 2 else [f"scale is {scale}"]

            def __enter__(self):
                return self

            def __exit__(self, *_):
                pass

            def states(self):
                pass

        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            for binary in ("tuna-compositor", "runa-tuna"):
                (out / binary).touch()
            argv = ["parity", directory, str(out / "runa-tuna"), "--out", str(out / "out"), "--scale", "2"]
            with mock.patch.object(parity, "Capture", Capture), \
                    mock.patch.object(parity, "elements", list), \
                    mock.patch.object(parity, "missing_settings", list), \
                    mock.patch.object(parity, "python_with_gtk", lambda: "python3"), \
                    mock.patch.object(parity.subprocess, "run", run), \
                    mock.patch.object(sys, "argv", argv):
                self.assertFalse(parity.main())
        welcome = next(argv for argv in ran if "--welcome" in argv)
        self.assertEqual(welcome[welcome.index("--scale") + 1], "2.0")


class Settings(unittest.TestCase):
    def test_night_light_is_needed(self):
        """Its button moves the others: without it, quick settings are cropped in the wrong place."""
        asked = []

        def run(argv, **_):
            asked.append(tuple(argv[2:]))
            return mock.Mock(returncode=int("night-light-enabled" in argv))

        with mock.patch.object(parity.subprocess, "run", run):
            missing = parity.missing_settings()
        self.assertEqual(missing, ["org.gnome.settings-daemon.plugins.color night-light-enabled"])
        self.assertIn(("org.gnome.desktop.interface", "icon-theme"), asked)

    def test_quick_settings_crops_show_the_same_button(self):
        """Do Not Disturb: before it, the shells have Night Light and Dark Style the other way round."""
        crops = {name: crop for name, _, crop, _ in parity.elements()}
        self.assertEqual(crops["quick-settings-off"],
                         {"gtk": "1078,166,178,50", "runa": "1078,166,178,50"})


if __name__ == "__main__":
    unittest.main()
