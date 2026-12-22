#!/usr/bin/env python3
"""scripts/tuna-workspace-motion-reference on a synthetic capture.

The capture is made up here to exercise the distiller. It is NOT GNOME output
and must never be used as a reference.
"""
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-workspace-motion-reference"
WIDTH, SPACING = 1280, 100
# Made-up slide progress per sample time; only the two ends are meaningful.
PROGRESS = {0: 0, 31: 0.3, 62: 0.5, 125: 0.8, 188: 0.9, 250: 1}
REFERENCE, RAW = "WORKSPACE-MOTION-REFERENCE ", "WORKSPACE-MOTION-RAW "
NOTICE = "::notice title=GNOME 51 workspace switch::"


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
    def distil(self, capture, *args, actions=False, summary=None):
        """Run the distiller; return the process and the reference, if any.

        The GitHub variables are set only on request, so the tests behave the
        same inside Actions.
        """
        env = {k: v for k, v in os.environ.items() if k not in ("GITHUB_ACTIONS", "GITHUB_STEP_SUMMARY")}
        if actions:
            env["GITHUB_ACTIONS"] = "true"
        if summary:
            env["GITHUB_STEP_SUMMARY"] = str(summary)
        with tempfile.TemporaryDirectory() as tmp:
            directory, out = Path(tmp) / "capture", Path(tmp) / "reference.json"
            directory.mkdir()
            (directory / "workspace-motion.json").write_text(json.dumps(capture))
            (directory / "image.txt").write_text("image synthetic\n")
            for ms in PROGRESS:
                (directory / f"workspace-switch-{ms:04d}.png").touch()
            (directory / "workspace-switch-settled.png").touch()
            done = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "--capture", str(directory), "--out", str(out), *args],
                capture_output=True, text=True, env=env)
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

    def lines(self, done, prefix):
        return [line for line in done.stdout.splitlines() if line.startswith(prefix)]

    def test_publish_prints_the_reference_as_the_last_line(self):
        done, reference = self.distil(synthetic_capture(), "--publish")
        self.assertEqual(done.returncode, 0, done.stderr)
        [line] = self.lines(done, REFERENCE)
        self.assertEqual(line, done.stdout.splitlines()[-1])
        self.assertEqual(json.loads(line.removeprefix(REFERENCE)), reference)
        self.assertEqual(self.lines(done, "::"), [])
        self.assertEqual(self.lines(done, RAW), [])

    def test_publish_emits_an_escaped_notice_in_actions(self):
        capture = synthetic_capture()
        capture["gnome_shell"] = "100% synthetic"
        done, reference = self.distil(capture, "--publish", actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        [notice] = self.lines(done, "::")
        self.assertTrue(notice.startswith(NOTICE), notice)
        self.assertIn("100%25 synthetic", notice)
        self.assertEqual(json.loads(notice.removeprefix(NOTICE).replace("%25", "%")), reference)
        self.assertTrue(done.stdout.splitlines()[-1].startswith(REFERENCE))

    def test_a_reference_too_long_for_a_notice_points_to_the_log(self):
        capture = synthetic_capture()
        # Under the limit until each % is escaped to three characters.
        capture["gnome_shell"] = "%" * 1500
        done, reference = self.distil(capture, "--publish", actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        [notice] = self.lines(done, "::")
        self.assertTrue(notice.startswith(NOTICE), notice)
        self.assertLess(len(notice), 300)
        self.assertIn("job log", notice)
        [line] = self.lines(done, REFERENCE)
        self.assertEqual(json.loads(line.removeprefix(REFERENCE)), reference)

    def test_publish_appends_to_the_step_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            summary.write_text("earlier\n")
            done, reference = self.distil(synthetic_capture(), "--publish", summary=summary)
            self.assertEqual(done.returncode, 0, done.stderr)
            text = summary.read_text()
        self.assertTrue(text.startswith("earlier\n"))
        fenced = text.split("```json\n")[1].split("```")[0]
        self.assertEqual(json.loads(fenced), reference)
        self.assertIn('\n "switch": {', fenced)

    def assert_rejected_with_raw(self, capture, message):
        done, reference = self.distil(capture, "--publish", actions=True)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(message, done.stderr)
        self.assertNotIn("Traceback", done.stderr)
        self.assertIsNone(reference)
        self.assertNotIn(REFERENCE, done.stdout)
        [line] = self.lines(done, RAW)
        return json.loads(line.removeprefix(RAW))

    def test_a_rejected_capture_publishes_its_raw_evidence(self):
        capture = synthetic_capture()
        capture["samples"][2]["popup"] = None
        raw = self.assert_rejected_with_raw(capture, "62 ms: switcher popup opacity was not recorded")
        self.assertEqual(raw["gnome_shell"], capture["gnome_shell"])
        self.assertEqual(raw["monitor"], capture["monitor"])
        self.assertEqual(raw["transitions"], capture["transitions"])
        self.assertEqual([s["t_ms"] for s in raw["samples"]], list(PROGRESS))
        self.assertEqual(raw["samples"][1], {
            "t_ms": 31, "spacing": SPACING, "popup": {"opacity": 255, "visible": True},
            "monitor_groups": [{"progress": 0.3, "container": {"x": -414, "translation_x": 0},
                                "workspace_x": [0, WIDTH + SPACING]}],
        })
        self.assertIsNone(raw["samples"][2]["popup"])

    def test_malformed_captures_publish_raw_evidence_without_a_traceback(self):
        no_samples = synthetic_capture()
        del no_samples["samples"]
        self.assert_rejected_with_raw(no_samples, "capture is missing samples")
        for malformed in (None, 3, [None], [{"t_ms": 0, "monitor_groups": 3}],
                          [{"t_ms": 0, "monitor_groups": [None, {"workspaces": [None]}]}]):
            with self.subTest(samples=malformed):
                self.assert_rejected_with_raw(synthetic_capture() | {"samples": malformed}, "")
        for capture in ([], synthetic_capture() | {"transitions": [None]},
                        synthetic_capture() | {"settled": 3}):
            with self.subTest(capture=capture):
                self.assert_rejected_with_raw(capture, "tuna-workspace-motion-reference: ")

    def test_without_publish_nothing_is_published(self):
        rejected = synthetic_capture()
        rejected["samples"][2]["popup"] = None
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            for capture in (synthetic_capture(), rejected):
                done, _ = self.distil(capture, actions=True, summary=summary)
                for prefix in (REFERENCE, RAW, "::"):
                    self.assertEqual(self.lines(done, prefix), [])
            self.assertFalse(summary.exists())


if __name__ == "__main__":
    unittest.main()
