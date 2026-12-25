#!/usr/bin/env python3
"""scripts/tuna-pointer-a11y-reference on synthetic captures.

The captures are made up here to exercise the distiller. They are NOT GNOME output
and must never be used as a reference.
"""
import json
import math
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-pointer-a11y-reference"
FRACTIONS = (0, 0.25, 0.5, 0.75, 1)
SIZE, TIMEOUT, ZOOM = 40, 1000, 100


def pie(pointer, fraction, scale=1, opacity=200):
    x, y = pointer[0] - SIZE / 2, pointer[1] - SIZE / 2
    grown = SIZE * (scale - 1) / 2
    return {
        "x": x, "y": y, "width": SIZE, "height": SIZE, "pivot": [0.5, 0.5],
        "rect": [x - grown, y - grown, SIZE * scale, SIZE * scale],
        "opacity": opacity, "scale_x": scale, "scale_y": scale, "angle": fraction * 2 * math.pi,
    }


def synthetic_capture():
    centre, corner = [300, 200], [10, 10]
    return {
        "gnome_shell": "synthetic, not GNOME output", "monitor": "600x400",
        "accent_color": "synthetic", "dwell_time_ms": TIMEOUT,
        "pie": {
            "input": "pointer", "pointer": centre,
            "style": {"border_width": 1, "border_color": "#010203ff", "background_color": "#0405067f"},
            "timeout": {
                "duration_ms": TIMEOUT,
                "transitions": [{"property": "opacity", "duration_ms": 200, "mode": "LINEAR"},
                                {"property": "angle", "duration_ms": TIMEOUT, "mode": "LINEAR"}],
                "samples": [{"fraction": f, "t_ms": f * TIMEOUT, "png": f"timeout-{i}.png", **pie(centre, f)}
                            for i, f in enumerate(FRACTIONS)],
            },
            "success": {
                "duration_ms": ZOOM,
                "transitions": [{"property": "scale-x", "duration_ms": ZOOM, "mode": "LINEAR"}],
                "samples": [{"fraction": f, "t_ms": f * ZOOM, "png": f"success-{i}.png",
                             **pie(centre, 1, 1 + f, 200 * (1 - f))} for i, f in enumerate(FRACTIONS)],
            },
        },
        "corner": {"input": "signal", "pointer": corner, "fraction": 0.5, "t_ms": TIMEOUT / 2,
                   "png": "corner.png", **pie(corner, 0.5)},
        "chooser": {
            "button": {"icon": "fake-one-symbolic", "accessible_name": "Fake", "rect": [500, 0, 30, 30],
                       "icon_rect": [507, 7, 16, 16]},
            "menu_rect": [400, 30, 180, 90],
            "rows": [{"label": name, "icon": f"fake-{name}-symbolic", "rect": [400, 30 + 40 * i, 180, 40],
                      "icon_rect": [410, 40 + 40 * i, 16, 16], "label_rect": [430, 40 + 40 * i, 90, 20]}
                     for i, name in enumerate(("one", "two"))],
            "png": "chooser.png",
        },
    }


def frames(capture):
    sampled = capture["pie"]["timeout"]["samples"] + capture["pie"]["success"]["samples"]
    return [r["png"] for r in (*sampled, capture["corner"], capture["chooser"])]


class PointerA11yReference(unittest.TestCase):
    def distil(self, capture, *options, missing=None):
        """Run the distiller; return the process and the reference, if any."""
        with tempfile.TemporaryDirectory() as tmp:
            directory, out = Path(tmp) / "capture", Path(tmp) / "reference.json"
            directory.mkdir()
            (directory / "pointer-a11y.json").write_text(json.dumps(capture))
            (directory / "image.txt").write_text("image synthetic\n")
            for name in frames(synthetic_capture()):
                if name != missing:
                    (directory / name).write_bytes(b"synthetic")
            done = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "--capture", str(directory), "--out", str(out), *options],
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
        self.assertRegex(reference["gnome"]["pointer_a11y_js_sha256"], "^[0-9a-f]{64}$")
        self.assertEqual(reference["gnome"]["image"], ["image", "synthetic"])
        measured = reference["pie"]
        self.assertEqual(measured["input"], "pointer")
        self.assertEqual(measured["style"]["border_width"], 1)
        self.assertEqual([s["fraction"] for s in measured["timeout"]["samples"]], list(FRACTIONS))
        self.assertAlmostEqual(measured["timeout"]["samples"][2]["angle"], math.pi, places=4)
        self.assertEqual(measured["timeout"]["samples"][2]["centre_offset"], [0, 0])
        self.assertEqual(measured["success"]["samples"][-1]["scale_x"], 2)
        self.assertEqual(measured["success"]["samples"][-1]["centre_offset"], [0, 0])
        self.assertEqual(reference["corner"]["input"], "signal")
        self.assertEqual(reference["corner"]["centre_offset"], [0, 0])
        self.assertEqual([r["label"] for r in reference["chooser"]["rows"]], ["one", "two"])

    def test_notices_hold_the_whole_reference(self):
        capture = synthetic_capture()
        # What a workflow command would misread: %, CR and LF.
        capture["chooser"]["rows"][0]["label"] = "100% fake\r\n::error::fake"
        done, reference = self.distil(capture, "--notices")
        self.assertEqual(done.returncode, 0, done.stderr)
        line, *notices = done.stdout.splitlines()
        self.assertEqual(json.loads(line), reference)
        published, titles = {}, []
        for notice in notices:
            self.assertLess(len(notice), 4000)
            title, message = re.fullmatch(r"::notice title=GNOME 51 pointer a11y ([a-z ]+)::(.*)", notice).groups()
            titles.append(title)
            self.assertNotRegex(message, "%(?!25|0D|0A)")
            text = message.replace("%0A", "\n").replace("%0D", "\r").replace("%25", "%")
            for name, value in json.loads(text).items():
                published.setdefault(name, {}).update(value)
        self.assertEqual(titles, ["gnome and pie style", "timeout", "success", "corner", "chooser"])
        self.assertEqual(published, reference)

    def test_an_oversized_notice_is_refused_after_the_reference_is_kept(self):
        capture = synthetic_capture()
        capture["chooser"]["rows"][0]["label"] = "x" * 4000
        done, reference = self.distil(capture, "--notices")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("the chooser notice is", done.stderr)
        self.assertEqual(json.loads(done.stdout), reference)

    def test_a_rejected_capture_has_no_notices(self):
        capture = synthetic_capture()
        capture.pop("corner")
        done, reference = self.distil(capture, "--notices")
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(done.stdout, "")
        self.assertIsNone(reference)

    def test_the_corner_offset_is_measured_not_assumed(self):
        capture = synthetic_capture()
        capture["corner"].update(x=0, y=0, rect=[0, 0, SIZE, SIZE])
        done, reference = self.distil(capture)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(reference["corner"]["centre_offset"], [10, 10])

    def test_partial_captures_are_rejected(self):
        for message, change in (
                ("capture is missing pie", lambda c: c.pop("pie")),
                ("capture is missing corner", lambda c: c.pop("corner")),
                ("capture is missing chooser", lambda c: c.update(chooser=None)),
                ("pie: input is None", lambda c: c["pie"].pop("input")),
                ("corner: input is 'guess'", lambda c: c["corner"].update(input="guess")),
                ("pie style: border_color", lambda c: c["pie"]["style"].pop("border_color")),
                ("pie style: border_width", lambda c: c["pie"]["style"].update(border_width=None)),
                ("timeout: sampled at", lambda c: c["pie"]["timeout"]["samples"].pop(1)),
                ("success: sampled at", lambda c: c["pie"]["success"].update(samples=[])),
                ("timeout: no transition", lambda c: c["pie"]["timeout"].update(transitions=[])),
                ("timeout transition: mode", lambda c: c["pie"]["timeout"]["transitions"][0].pop("mode")),
                ("timeout 0.5: angle", lambda c: c["pie"]["timeout"]["samples"][2].update(angle=None)),
                ("timeout 0.5: rect", lambda c: c["pie"]["timeout"]["samples"][2].update(rect=[1, 2, 3])),
                ("success 1: scale_y", lambda c: c["pie"]["success"]["samples"][4].pop("scale_y")),
                ("corner: sampled at", lambda c: c["corner"].update(fraction=0)),
                ("chooser: no rows", lambda c: c["chooser"].update(rows=[])),
                ("chooser row 1: icon", lambda c: c["chooser"]["rows"][1].update(icon="")),
                ("chooser button: accessible_name", lambda c: c["chooser"]["button"].pop("accessible_name")),
                ("capture is malformed", lambda c: c.update(pie=3)),
                ("capture failed at chooser: fake boom", lambda c: c.update(stage="chooser", error="fake boom"))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture)
                self.assert_rejected(capture, message)
        self.assert_rejected([], "capture is malformed")

    def test_every_missing_frame_is_rejected(self):
        for name in frames(synthetic_capture()):
            with self.subTest(frame=name):
                self.assert_rejected(synthetic_capture(), f"frame {name} is missing", missing=name)

    def test_an_unanimated_pie_is_rejected(self):
        capture = synthetic_capture()
        for sample in capture["pie"]["timeout"]["samples"]:
            sample["angle"] = 0
        self.assert_rejected(capture, "the pie did not fill")
        capture = synthetic_capture()
        for sample in capture["pie"]["success"]["samples"]:
            sample.update(scale_x=1, scale_y=1, opacity=200)
        self.assert_rejected(capture, "the success zoom did not change the pie")


if __name__ == "__main__":
    unittest.main()
