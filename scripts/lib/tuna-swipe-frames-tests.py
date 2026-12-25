#!/usr/bin/env python3
"""Tests for tuna-swipe-frames.py on made-up frames (never GNOME output)."""
import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image, ImageDraw

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("tuna_swipe_frames", Path(__file__).with_name("tuna-swipe-frames.py"))
frames = importlib.util.module_from_spec(spec)
spec.loader.exec_module(frames)

REFERENCE = {"cases": [
    {"name": "overview-return", "held": [{}, {}]},
    {"name": "overview-flick", "held": []},
]}
NAMES = ["swipe-gnome51-overview-return-held-0.png", "swipe-gnome51-overview-return-held-1.png",
         "swipe-gnome51-overview-return-settled.png", "swipe-gnome51-overview-flick-settled.png"]


def frame(path, offset=0, clock=0):
    """A desktop with a window `offset` px over, under a panel."""
    image = Image.new("RGB", (1280, 800), (40, 60, 200))
    draw = ImageDraw.Draw(image)
    draw.rectangle((0, 0, 1279, 31), fill=(20, 20, 20))
    draw.rectangle((600, 8, 600 + clock, 24), fill=(255, 255, 255))
    draw.rectangle((300 + offset, 200, 800 + offset, 600), fill=(220, 40, 40))
    image.save(path)


class SwipeFrames(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        for name, offset in zip(NAMES, (100, 200, 0, 0)):
            frame(self.directory / name, offset)

    def problems(self):
        return frames.problems(REFERENCE, self.directory)

    def test_complete_frames_pass(self):
        self.assertEqual(self.problems(), [])

    def test_every_expected_frame_is_required(self):
        for name in NAMES:
            with self.subTest(name):
                path = self.directory / name
                kept = path.read_bytes()
                path.unlink()
                self.assertIn(name, " ".join(self.problems()))
                path.write_bytes(kept)

    def test_a_blank_frame_fails(self):
        Image.new("RGB", (1280, 800)).save(self.directory / NAMES[3])
        self.assertIn("blank", " ".join(self.problems()))

    def test_an_unreadable_frame_fails(self):
        (self.directory / NAMES[3]).write_bytes(b"")
        self.assertIn(NAMES[3], " ".join(self.problems()))

    def test_a_frame_of_another_size_fails(self):
        Image.open(self.directory / NAMES[3]).resize((640, 400)).save(self.directory / NAMES[3])
        self.assertIn("640x400", " ".join(self.problems()))

    def test_a_held_frame_like_the_settled_one_fails(self):
        frame(self.directory / NAMES[1], 0)
        self.assertIn(NAMES[1], " ".join(self.problems()))

    def test_a_held_workspace_swipe_needs_the_gap_between_workspaces(self):
        reference = {"cases": [{"name": "workspace-return", "held": [{"container_x": -276}]}]}
        held = self.directory / "swipe-gnome51-workspace-return-held-0.png"
        frame(self.directory / "swipe-gnome51-workspace-return-settled.png")
        frame(held, -276)
        self.assertIn("gap", " ".join(frames.problems(reference, self.directory)))
        image = Image.open(held)
        ImageDraw.Draw(image).rectangle((1004, 32, 1103, 799), fill=(46, 46, 51))
        image.save(held)
        self.assertEqual(frames.problems(reference, self.directory), [])

    def test_a_change_in_the_panel_alone_does_not_count(self):
        frame(self.directory / NAMES[0], 0, clock=60)
        self.assertIn(NAMES[0], " ".join(self.problems()))


if __name__ == "__main__":
    unittest.main()
