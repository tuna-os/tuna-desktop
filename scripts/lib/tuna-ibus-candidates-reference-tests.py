#!/usr/bin/env python3
"""scripts/tuna-ibus-candidates-reference on synthetic captures.

The captures are made up here to exercise the distiller. They are NOT GNOME output
and must never be used as a reference.
"""
import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-ibus-candidates-reference"
PNG = b"\x89PNG\r\n\x1a\nsynthetic"
IMAGE = "image synthetic\ngnome-shell-0-synthetic\nibus-0-synthetic\n"


def synthetic_capture():
    return {
        "gnome_shell": "synthetic, not GNOME output", "monitor": [600, 400], "accent_color": "synthetic",
        "engine": "tuna-test", "png": "ibus-candidates.png",
        "client": {"title": "Fake", "rect": [100, 100, 300, 100]},
        # GTK 4 reports its caret with no width (gtktext.c, update_im_cursor_location).
        "caret": [150, 140, 0, 20],
        "popup": {"rect": [130, 170, 90, 100], "boxpointer_rect": [130, 160, 90, 110], "arrow_side": "TOP"},
        "gap": 10,
        "orientation": "vertical", "selected_row": 0,
        "candidates": [
            {"label": str(i + 1), "text": text, "selected": i == 0, "unknown_glyphs": 0,
             "rect": [135, 175 + 30 * i, 80, 30], "label_rect": [140, 180 + 30 * i, 15, 20],
             "text_rect": [155, 180 + 30 * i, 20, 20]}
            for i, text in enumerate("你尼泥")],
        "page_buttons": {"visible": False},
        "style": {
            "boxpointer": {"arrow_rise": 10},
            "content": {"padding": [5, 5, 5, 5], "spacing": 5, "border_width": 1, "border_radius": 7,
                        "background_color": "#010203ff"},
            "row": {"padding": [5, 5, 5, 5], "border_radius": 3},
            "selected_row": {"background_color": "#040506ff", "color": "#070809ff"},
            "index_label": {"padding": [0, 5, 0, 0], "font": "Fake 1", "color": "#0a0b0cff"},
            "candidate_label": {"font": "Fake 2", "color": "#0d0e0fff"},
        },
    }


class IbusCandidatesReference(unittest.TestCase):
    def distil(self, capture, image=IMAGE, frame=PNG):
        """Run the distiller on a record (or its raw text); return the process and the reference, if any."""
        with tempfile.TemporaryDirectory() as tmp:
            directory, out = Path(tmp) / "capture", Path(tmp) / "reference.json"
            directory.mkdir()
            if capture is not None:
                (directory / "ibus-candidates.json").write_text(
                    capture if isinstance(capture, str) else json.dumps(capture))
            (directory / "image.txt").write_text(image)
            if frame is not None:
                (directory / "ibus-candidates.png").write_bytes(frame)
            done = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "--capture", str(directory), "--out", str(out)],
                capture_output=True, text=True)
            return done, json.loads(out.read_text()) if out.exists() else None

    def assert_rejected(self, capture, message, **kwargs):
        done, reference = self.distil(capture, **kwargs)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(message, done.stderr)
        self.assertNotIn("Traceback", done.stderr)
        self.assertEqual(done.stdout, "")
        self.assertIsNone(reference)

    def test_a_complete_capture_is_distilled_and_printed(self):
        done, reference = self.distil(synthetic_capture())
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(json.loads(done.stdout), reference)
        self.assertEqual(reference["gnome"]["image"], "synthetic")
        self.assertEqual(reference["gnome"]["packages"], ["gnome-shell-0-synthetic", "ibus-0-synthetic"])
        self.assertEqual(
            reference["gnome"]["ibus_candidates_js_sha256"],
            hashlib.sha256((ROOT / "tests/gnome-reference/ibus-candidates.js").read_bytes()).hexdigest())
        self.assertEqual(reference["gap"], 10)
        self.assertEqual(reference["caret"], [150, 140, 0, 20])
        self.assertEqual(reference["selected_row"], 0)
        self.assertEqual([c["text"] for c in reference["candidates"]], ["你", "尼", "泥"])
        self.assertEqual([c["label"] for c in reference["candidates"]], ["1", "2", "3"])
        self.assertFalse(reference["page_buttons"]["visible"])
        self.assertEqual(reference["style"], synthetic_capture()["style"])

    def test_a_horizontal_popup_is_measured_too(self):
        capture = synthetic_capture()
        capture["orientation"] = "horizontal"
        for i, row in enumerate(capture["candidates"]):
            row.update(rect=[135 + 25 * i, 175, 25, 30], label_rect=[137 + 25 * i, 180, 5, 20],
                       text_rect=[142 + 25 * i, 180, 15, 20])
        done, reference = self.distil(capture)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(reference["orientation"], "horizontal")

    def test_a_truncated_record_is_rejected(self):
        text = json.dumps(synthetic_capture())
        self.assert_rejected(text[:len(text) // 2], "cannot read the capture")
        self.assert_rejected(None, "cannot read the capture")
        self.assert_rejected([], "capture is malformed")

    def test_incomplete_and_inconsistent_records_are_rejected(self):
        for message, change in (
                ("capture failed at popup: fake boom", lambda c: c.update(stage="popup", error="fake boom")),
                ("capture failed at engine", lambda c: c.update(stage="engine", error="")),
                ("capture is missing popup", lambda c: c.pop("popup")),
                ("capture is missing caret", lambda c: c.pop("caret")),
                ("capture is missing candidates", lambda c: c.update(candidates=[])),
                ("capture is missing style", lambda c: c.pop("style")),
                ("engine is 'other'", lambda c: c.update(engine="other")),
                ("popup: rect", lambda c: c["popup"].update(rect=[1, 2, 3])),
                ("popup: rect", lambda c: c["popup"].update(rect=[130, 170, 0, 100])),
                ("popup: arrow_side", lambda c: c["popup"].pop("arrow_side")),
                ("caret: rect has no height", lambda c: c.update(caret=[150, 140, 0, 0])),
                ("caret: rect has a negative width", lambda c: c.update(caret=[150, 140, -1, 20])),
                ("caret: rect is not 4 numbers", lambda c: c.update(caret=[150, 140, 20])),
                ("caret: rect is not 4 numbers", lambda c: c.update(caret=[150, 140, float("nan"), 20])),
                ("the caret is outside the client window", lambda c: c.update(caret=[0, 140, 0, 20])),
                ("client: rect is empty", lambda c: c["client"].update(rect=[150, 100, 0, 100])),
                ("the popup is outside the monitor", lambda c: c.update(monitor=[200, 400])),
                ("gap was not recorded", lambda c: c.pop("gap")),
                ("gap is 6", lambda c: c.update(gap=6)),
                ("the popup covers the caret", lambda c: (c.update(gap=-10), c["popup"].update(rect=[130, 150, 90, 120]))),
                ("candidates are ['你', '泥', '尼']", lambda c: (c["candidates"][1].update(text="泥"),
                                                              c["candidates"][2].update(text="尼"))),
                ("candidates are ['你', '尼']", lambda c: c["candidates"].pop()),
                ("index labels are", lambda c: c["candidates"][2].update(label="4")),
                ("candidate 1: text_rect", lambda c: c["candidates"][1].pop("text_rect")),
                ("candidate 1: label_rect is empty",
                 lambda c: c["candidates"][1].update(label_rect=[140, 210, 0, 20])),
                ("candidate 1: rect is outside the popup", lambda c: c["candidates"][1].update(rect=[0, 205, 80, 30])),
                ("candidate 1: label_rect is outside its row",
                 lambda c: c["candidates"][1].update(label_rect=[140, 180, 15, 20])),
                ("candidate 1: 1 glyphs", lambda c: c["candidates"][1].update(unknown_glyphs=1)),
                ("candidate 1: unknown_glyphs", lambda c: c["candidates"][1].pop("unknown_glyphs")),
                ("the selected rows are [0, 1]", lambda c: c["candidates"][1].update(selected=True)),
                ("the selected rows are []", lambda c: c["candidates"][0].update(selected=False)),
                ("selected_row is 1", lambda c: c.update(selected_row=1)),
                ("selected_row is False", lambda c: c.update(selected_row=False)),
                ("orientation is 'diagonal'", lambda c: c.update(orientation="diagonal")),
                ("do not follow each other in a horizontal popup", lambda c: c.update(orientation="horizontal")),
                ("page_buttons: visible", lambda c: c["page_buttons"].update(visible=None)),
                ("page buttons show", lambda c: c["page_buttons"].update(visible=True)),
                ("style boxpointer: arrow_rise", lambda c: c["style"]["boxpointer"].pop("arrow_rise")),
                ("style content: padding", lambda c: c["style"]["content"].update(padding=5)),
                ("style content: spacing", lambda c: c["style"]["content"].pop("spacing")),
                ("style row: padding", lambda c: c["style"]["row"].pop("padding")),
                ("style candidate_label: font", lambda c: c["style"]["candidate_label"].update(font="")),
                ("capture is malformed", lambda c: c["style"].pop("selected_row")),
                ("capture is malformed", lambda c: c.update(popup=3))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture)
                self.assert_rejected(capture, message)

    def test_a_missing_or_empty_frame_is_rejected(self):
        self.assert_rejected(synthetic_capture(), "frame ibus-candidates.png is missing", frame=None)
        self.assert_rejected(synthetic_capture(), "frame ibus-candidates.png is not a PNG", frame=b"")

    def test_an_unidentified_image_is_rejected(self):
        for image, message in (
                ("", "names no image"),
                ("image synthetic\ngnome-shell-0-synthetic\n", "no ibus package"),
                ("image synthetic\ngnome-shell-0-synthetic\nibus-libs-0-synthetic\n", "no ibus package"),
                ("image synthetic\ngnome-shell-0-synthetic\npackage ibus is not installed\n", "no ibus package"),
                ("image synthetic\nibus-0-synthetic\n", "no gnome-shell package")):
            with self.subTest(image=image):
                self.assert_rejected(synthetic_capture(), message, image=image)


if __name__ == "__main__":
    unittest.main()
