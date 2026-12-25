#!/usr/bin/env python3
"""scripts/tuna-workspace-motion-reference on synthetic captures.

The captures are made up here to exercise the distiller. They are NOT GNOME output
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


SWIPE_REFERENCE, SWIPE_RAW = "WORKSPACE-SWIPE-REFERENCE ", "WORKSPACE-SWIPE-RAW "
SWIPE_VALUES = "WORKSPACE-SWIPE-VALUES "
DIGEST = "0123456789abcdef" * 4


def synthetic_swipe_capture():
    """Made-up positions; the releases follow no real curve."""
    distance = WIDTH + SPACING

    def at(progress, png):
        return {"progress": progress, "container_x": -round(progress * distance), "png": png}

    def swipe(name, travel, end):
        return {
            "name": name, "begin_ms": 1000, "end_ms": 1000 + 20 * len(travel),
            "base_distance": distance, "snap_points": [0, 1, 2], "initial_progress": 0,
            "updates": [{"time_ms": 1000 + 20 * i, "delta": 40,
                         **at(p, f"workspace-swipe-{name}-held-{i}.png")} for i, p in enumerate(travel)],
            "release": {
                "end_progress": end, "duration_ms": 200, "mode": "EASE_OUT_CUBIC",
                "samples": [{"fraction": f, "t_ms": 200 * f,
                             **at(travel[-1] + (end - travel[-1]) * f, f"workspace-swipe-{name}-release-{i}.png")}
                            for i, f in enumerate((0, 0.25, 0.5, 0.75, 1))],
            },
            "settled": {"active": end, "png": f"workspace-swipe-{name}-settled.png"},
        }

    return {
        "gnome_shell": "synthetic, not GNOME output", "monitor": f"{WIDTH}x800",
        "dynamic_workspaces": True, "workspaces_only_on_primary": True,
        "swipes": [swipe("drag-next", (0.1, 0.4, 0.6), 1), swipe("drag-back", (0.1, 0.3), 0),
                   swipe("flick-next", (0.1, 0.4), 1)],
    }


class WorkspaceSwipeReference(unittest.TestCase):
    def distil(self, capture, *args, missing=None):
        env = {k: v for k, v in os.environ.items() if k not in ("GITHUB_ACTIONS", "GITHUB_STEP_SUMMARY")}
        with tempfile.TemporaryDirectory() as tmp:
            directory, out = Path(tmp) / "capture", Path(tmp) / "reference.json"
            directory.mkdir()
            (directory / "workspace-swipe.json").write_text(json.dumps(capture))
            (directory / "image.txt").write_text(f"image {DIGEST} package-1\n")
            for swipe in synthetic_swipe_capture()["swipes"]:
                for frame in (*swipe["updates"], *swipe["release"]["samples"], swipe["settled"]):
                    if frame["png"] != missing:
                        (directory / frame["png"]).touch()
            done = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "--swipe", "--capture", str(directory),
                 "--out", str(out), *args], capture_output=True, text=True, env=env)
            return done, json.loads(out.read_text()) if out.exists() else None

    def assert_rejected(self, capture, message, **kwargs):
        done, reference = self.distil(capture, "--publish", **kwargs)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(message, done.stderr)
        self.assertNotIn("Traceback", done.stderr)
        self.assertIsNone(reference)
        [line] = [li for li in done.stdout.splitlines() if li.startswith(SWIPE_RAW)]
        self.assertEqual(json.loads(line.removeprefix(SWIPE_RAW)), capture)

    def test_a_complete_swipe_keeps_input_positions_and_release(self):
        done, reference = self.distil(synthetic_swipe_capture(), "--publish")
        self.assertEqual(done.returncode, 0, done.stderr)
        # The short values line is last, so the job log's tail always holds it.
        line, last = done.stdout.splitlines()[-2:]
        self.assertEqual(json.loads(line.removeprefix(SWIPE_REFERENCE)), reference)
        self.assertTrue(last.startswith(SWIPE_VALUES), last)
        self.assertRegex(reference["gnome"]["workspace_swipe_js_sha256"], "^[0-9a-f]{64}$")
        swipes = {s["name"]: s for s in reference["swipes"]}
        self.assertEqual(list(swipes), ["drag-next", "drag-back", "flick-next"])
        drag = swipes["drag-next"]
        self.assertEqual(drag["spacing"], SPACING)
        self.assertEqual(drag["updates"][1],
                         {"time_ms": 20, "delta": 40, "progress": 0.4, "container_x": -552})
        self.assertEqual(drag["release"]["duration_ms"], 200)
        self.assertEqual(drag["settled_workspace"], 1)
        self.assertEqual(swipes["drag-back"]["settled_workspace"], 0)

    def values(self, capture):
        done, reference = self.distil(capture, "--publish")
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.splitlines()[-1], reference

    def test_the_values_line_holds_every_measured_value(self):
        line, reference = self.values(synthetic_swipe_capture())
        digest, version, script_sha256, swipes = json.loads(line.removeprefix(SWIPE_VALUES))
        self.assertEqual(digest, DIGEST)
        self.assertEqual(version, reference["gnome"]["gnome_shell"])
        self.assertEqual(script_sha256, reference["gnome"]["workspace_swipe_js_sha256"])
        # Rebuilt from the documented array order alone.
        rebuilt = [{
            "name": name, "spacing": spacing, "snap_points": snap_points, "initial_progress": initial,
            "updates": [dict(zip(("time_ms", "delta", "progress", "container_x"), u, strict=True))
                        for u in updates],
            "end_ms": end_ms,
            "release": {"end_progress": end, "duration_ms": duration, "mode": mode,
                        "samples": [dict(zip(("t_ms", "progress", "container_x"), r, strict=True))
                                    for r in samples]},
            "settled_workspace": settled,
        } for name, spacing, snap_points, initial, updates, end_ms,
            (end, duration, mode, samples), settled in swipes]
        self.assertEqual(rebuilt, reference["swipes"])

    def test_the_values_line_of_a_full_recording_stays_under_2000_characters(self):
        # As many movements as workspace-swipe.js makes, with long numbers.
        capture = synthetic_swipe_capture()
        for swipe, count in zip(capture["swipes"], (6, 4, 4), strict=True):
            first, distance = swipe["updates"][0], swipe["base_distance"]
            swipe["updates"] = []
            for i in range(count):
                progress = 0.1234567 * (i + 1)
                swipe["updates"].append(first | {"time_ms": 1000 + 100 * i, "progress": progress,
                                                 "container_x": -round(progress * distance)})
            for sample in swipe["release"]["samples"][:-1]:
                sample.update(t_ms=123, progress=0.7654321, container_x=-round(0.7654321 * distance))
        line, reference = self.values(capture)
        self.assertEqual([len(s["updates"]) for s in reference["swipes"]], [6, 4, 4])
        self.assertLess(len(line), 2000)

    def test_incomplete_swipes_are_rejected_with_raw_evidence(self):
        def edit(change):
            capture = synthetic_swipe_capture()
            change(capture["swipes"])
            return capture

        for message, change in (
                ("swipes are", lambda s: s.pop()),
                ("drag-next: the held swipe did not follow the fingers",
                 lambda s: [u.update(progress=0, container_x=0) for u in s[0]["updates"]]),
                ("drag-next: container_x", lambda s: s[0]["updates"][1].update(container_x=0)),
                ("drag-back: release sampled at", lambda s: s[1]["release"]["samples"].pop()),
                ("drag-back: the release has no duration", lambda s: s[1]["release"].update(duration_ms=0)),
                ("flick-next: the release ended at",
                 lambda s: s[2]["release"]["samples"][-1].update(progress=0.5, container_x=-690)),
                ("flick-next: settled on workspace 0", lambda s: s[2]["settled"].update(active=0)),
                ("capture is malformed", lambda s: s[0].pop("release"))):
            with self.subTest(message=message):
                self.assert_rejected(edit(change), message)

    def test_a_failed_capture_and_a_missing_frame_are_rejected(self):
        self.assert_rejected(synthetic_swipe_capture() | {"error": "fake boom"}, "capture failed: fake boom")
        frame = "workspace-swipe-drag-back-held-1.png"
        self.assert_rejected(synthetic_swipe_capture(), f"frame {frame} is missing", missing=frame)


if __name__ == "__main__":
    unittest.main()
