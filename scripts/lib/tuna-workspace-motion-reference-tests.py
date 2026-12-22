#!/usr/bin/env python3
"""scripts/tuna-workspace-motion-reference on a synthetic capture.

The capture is made up here to exercise the distiller. It is NOT GNOME output
and must never be used as a reference.
"""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-workspace-motion-reference"
WIDTH, SPACING = 1280, 100
# Made-up slide progress per sample time; only the two ends are meaningful.
PROGRESS = {0: 0, 31: 0.3, 62: 0.5, 125: 0.8, 188: 0.9, 250: 1}


def synthetic_capture():
    distance = WIDTH + SPACING
    return {
        "gnome_shell": "synthetic, not GNOME output",
        "monitor": f"{WIDTH}x800",
        "dynamic_workspaces": True,
        "workspaces_only_on_primary": True,
        "transitions": [{"target": "MonitorGroup", "property": "progress",
                         "duration_ms": 250, "mode": "EASE_OUT_CUBIC"}],
        "samples": [{
            "t_ms": ms, "png": f"workspace-switch-{ms:04d}.png", "spacing": SPACING,
            "monitor_groups": [{
                "progress": p, "x": 0, "translation_x": 0,
                # GNOME's progress setter moves the container's x.
                "container": {"x": -round(p * distance), "translation_x": 0},
                "workspaces": [{"x": 0, "translation_x": 0}, {"x": distance, "translation_x": 0}],
            }],
            "popup": {"opacity": 255, "visible": True},
        } for ms, p in PROGRESS.items()],
        "settled": {"png": "workspace-switch-settled.png"},
    }


class WorkspaceMotionReference(unittest.TestCase):
    def distil(self, capture):
        """Run the distiller; return the process and the reference, if any."""
        with tempfile.TemporaryDirectory() as tmp:
            directory, out = Path(tmp) / "capture", Path(tmp) / "reference.json"
            directory.mkdir()
            (directory / "workspace-motion.json").write_text(json.dumps(capture))
            (directory / "image.txt").write_text("image synthetic\n")
            for shot in [*capture["samples"], capture["settled"]]:
                (directory / shot["png"]).touch()
            done = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "--capture", str(directory), "--out", str(out)],
                capture_output=True, text=True)
            return done, json.loads(out.read_text()) if out.exists() else None

    def assert_rejected(self, capture, message):
        done, reference = self.distil(capture)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(message, done.stderr)
        self.assertIsNone(reference)

    def test_a_complete_capture_slides_by_the_width_plus_spacing(self):
        done, reference = self.distil(synthetic_capture())
        self.assertEqual(done.returncode, 0, done.stderr)
        rows = {row["t_ms"]: row for row in reference["switch"]["samples"]}
        self.assertEqual(list(rows), list(PROGRESS))
        self.assertEqual(rows[0]["dx_fraction"], 0)
        self.assertAlmostEqual(rows[250]["dx_fraction"], -(WIDTH + SPACING) / WIDTH, places=4)

    def test_a_capture_without_movement_is_rejected(self):
        capture = synthetic_capture()
        for sample in capture["samples"]:
            sample["monitor_groups"][0]["container"]["x"] = 0
        self.assert_rejected(capture, "the slide did not move")

    def test_a_missing_popup_is_rejected(self):
        capture = synthetic_capture()
        capture["samples"][2]["popup"] = None
        self.assert_rejected(capture, "62 ms: switcher popup opacity was not recorded")


if __name__ == "__main__":
    unittest.main()
