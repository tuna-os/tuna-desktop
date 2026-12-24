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
            def __init__(self, name, *_):
                self.name, self.failures = name, [f"{name}: locked"]

            def __enter__(self):
                return self

            def __exit__(self, *_):
                pass

            def states(self):
                if self.name == "runa":
                    raise RuntimeError("no display")

        with mock.patch.object(parity, "Capture", Capture), \
                mock.patch.object(parity, "python_with_gtk", lambda: "python3"):
            status, _, saved = self.run_parity(("dash", "same", 0.0), options=())
        self.assertTrue(status)
        self.assertEqual(sorted(saved.splitlines()), ["gtk: locked", "runa: locked", "runa: no display"])

    def test_without_a_needed_setting_it_does_not_start(self):
        def start(*_):
            self.fail("it started a session")

        with mock.patch.object(parity, "Capture", start):
            status, errors, saved = self.run_parity(options=(), missing=["org.example key"])
        self.assertTrue(status)
        self.assertIn("org.example key is not installed", saved)
        self.assertIn(saved.strip(), errors)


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
