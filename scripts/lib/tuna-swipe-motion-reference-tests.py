#!/usr/bin/env python3
"""scripts/tuna-swipe-motion-reference on synthetic captures.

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

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-swipe-motion-reference"
DISTANCE = 1380
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "SWIPE-MOTION-REFERENCE ", "SWIPE-MOTION-RAW "
TITLE = "GNOME 51 touchpad swipes"


def synthetic_capture():
    """Made-up positions and durations."""
    def case(name, axis, held, end):
        def at(progress):
            if axis == "vertical":
                return {"progress": progress, "tracker_progress": progress}
            return {"progress": progress, "tracker_progress": progress,
                    "container_x": -round(progress * DISTANCE)}

        settled = at(end)
        del settled["tracker_progress"]
        return {
            "name": name, "axis": axis, "initial": {"progress": 0},
            **({"base_distance": DISTANCE} if axis == "horizontal" else {}),
            "events": [{"phase": phase, "t_ms": t, "dx": dx, "dy": 0} for phase, t, dx in
                       (("BEGIN", 0, 0), ("UPDATE", 100, -20), ("UPDATE", 200, -20), ("END", 216, 0))],
            "held": [{"t_ms": 100 * (i + 1), **at(p), "png": f"swipe-{name}-held-{i}.png"}
                     for i, p in enumerate(held)],
            "release": {"duration_ms": 321, "end_progress": end},
            "settled": {**settled, "overview_visible": axis == "vertical" and end == 1,
                        "active_workspace": end if axis == "horizontal" else 0,
                        "png": f"swipe-{name}-settled.png"},
        }

    return {
        "gnome_shell": "synthetic, not GNOME output", "monitor": "1280x800",
        "input": "made up", "natural_scroll": True,
        "cases": [case("overview-return", "vertical", (0.25, 0.5), 0),
                  case("overview-flick", "vertical", (), 1),
                  case("workspace-return", "horizontal", (0.25, 0.5), 0),
                  case("workspace-flick", "horizontal", (), 1)],
    }


class SwipeMotionReference(unittest.TestCase):
    def distil(self, capture, *args, missing=None, image=IMAGE, actions=False, summary=None):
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
            (directory / "swipe-motion.json").write_text(json.dumps(capture))
            (directory / "image.txt").write_text(image)
            for case in synthetic_capture()["cases"]:
                for frame in (*case["held"], case["settled"]):
                    if frame["png"] != missing:
                        (directory / frame["png"]).write_bytes(b"synthetic")
            done = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "--capture", str(directory), "--out", str(out), *args],
                capture_output=True, text=True, env=env)
            return done, json.loads(out.read_text()) if out.exists() else None

    def notices(self, done):
        """Each notice's title and JSON, unescaped as GitHub does."""
        found = []
        for line in done.stdout.splitlines():
            if line.startswith("::"):
                title, text = line.removeprefix("::notice title=").split("::", 1)
                self.assertLessEqual(len(text), 4096)
                text = text.replace("%0D", "\r").replace("%0A", "\n").replace("%25", "%")
                found.append((title, json.loads(text)))
        return found

    def assert_rejected(self, capture, message, **kwargs):
        done, reference = self.distil(capture, "--publish", actions=True, **kwargs)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(message, done.stderr)
        self.assertNotIn("Traceback", done.stderr)
        self.assertIsNone(reference)
        self.assertNotIn(REFERENCE, done.stdout)
        self.assertEqual(self.notices(done), [])
        last = done.stdout.splitlines()[-1]
        self.assertEqual(json.loads(last.removeprefix(RAW)), capture)

    def test_a_complete_capture_keeps_input_holds_and_release(self):
        done, reference = self.distil(synthetic_capture(), "--publish")
        self.assertEqual(done.returncode, 0, done.stderr)
        last = done.stdout.splitlines()[-1]
        self.assertEqual(json.loads(last.removeprefix(REFERENCE)), reference)
        gnome = reference["gnome"]
        self.assertEqual(gnome["gnome_shell"], "synthetic, not GNOME output")
        self.assertEqual(gnome["image"][:2], ["image", "sha256:synthetic"])
        self.assertRegex(gnome["swipe_motion_js_sha256"], "^[0-9a-f]{64}$")
        self.assertEqual((reference["input"], reference["natural_scroll"]), ("made up", True))
        cases = {c["name"]: c for c in reference["cases"]}
        self.assertEqual(list(cases), ["overview-return", "overview-flick", "workspace-return", "workspace-flick"])
        self.assertEqual(cases["overview-return"]["held"],
                         [{"t_ms": 100, "progress": 0.25}, {"t_ms": 200, "progress": 0.5}])
        back = cases["workspace-return"]
        self.assertEqual(back["held"][1], {"t_ms": 200, "progress": 0.5, "container_x": -690})
        self.assertEqual(back["base_distance"], DISTANCE)
        self.assertEqual(back["events"], synthetic_capture()["cases"][2]["events"])
        self.assertEqual(back["release"], {"duration_ms": 321, "end_progress": 0})
        self.assertEqual(cases["workspace-flick"]["release"]["end_progress"], 1)

    def test_without_publish_only_the_file_is_written(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            done, reference = self.distil(synthetic_capture(), actions=True, summary=summary)
            self.assertFalse(summary.exists())
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIsNotNone(reference)
        self.assertNotIn(REFERENCE, done.stdout)
        self.assertEqual(self.notices(done), [])

    def test_publish_emits_an_escaped_notice_only_in_actions(self):
        capture = synthetic_capture() | {"input": "100% made up"}
        done, reference = self.distil(capture, "--publish", actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("100%25 made up", done.stdout)
        self.assertEqual(self.notices(done), [(TITLE, reference)])
        self.assertTrue(done.stdout.splitlines()[-1].startswith(REFERENCE))
        done, _ = self.distil(capture, "--publish")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertNotIn("::", done.stdout)

    def test_a_reference_too_long_for_a_notice_is_split_by_case(self):
        # Under the limit until each % is escaped to three characters.
        capture = synthetic_capture() | {"input": "%" * 1000, "fingers": 3}
        done, reference = self.distil(capture, "--publish", actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertLess(len(json.dumps(reference, separators=(",", ":"))), 4096)
        (title, identity), *cases = self.notices(done)
        self.assertEqual(title, TITLE)
        self.assertEqual(list(identity), ["gnome", "input", "fingers", "natural_scroll"])
        self.assertEqual([t for t, _ in cases], [f"{TITLE}: {c['name']}" for c in reference["cases"]])
        self.assertEqual(identity | {"cases": [c for _, c in cases]}, reference)
        last = done.stdout.splitlines()[-1]
        self.assertEqual(json.loads(last.removeprefix(REFERENCE)), reference)

    def test_publish_appends_to_the_step_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            summary.write_text("earlier\n")
            done, reference = self.distil(synthetic_capture(), "--publish", summary=summary)
            self.assertEqual(done.returncode, 0, done.stderr)
            text = summary.read_text()
        self.assertTrue(text.startswith(f"earlier\n### {TITLE}\n"), text)
        fenced = text.split("```json\n")[1].split("```")[0]
        self.assertEqual(json.loads(fenced), reference)
        self.assertIn('\n "cases": [', fenced)

    def test_incomplete_or_wrong_cases_are_rejected(self):
        for message, change in (
                ("cases are", lambda c: c.pop()),
                ("overview-return: 1 held positions, expected 2", lambda c: c[0]["held"].pop()),
                ("overview-return: a hold never moved",
                 lambda c: [h.update(progress=0, tracker_progress=0) for h in c[0]["held"]]),
                ("workspace-return: a hold never moved",
                 lambda c: c[2]["held"][1].update(c[2]["held"][0])),
                ("workspace-return: a hold was drawn at 0.5, not the tracker's 0.4",
                 lambda c: c[2]["held"][1].update(tracker_progress=0.4)),
                ("workspace-return: container_x 0 does not match progress 0.5",
                 lambda c: c[2]["held"][1].update(container_x=0)),
                ("workspace-return: missing container_x", lambda c: c[2]["held"][0].pop("container_x")),
                ("overview-return: missing progress", lambda c: c[0]["held"][0].update(progress=None)),
                ("overview-return: missing dx", lambda c: c[0]["events"][1].pop("dx")),
                ("overview-return: the events are not one swipe", lambda c: c[0]["events"].pop()),
                ("overview-flick: missing duration_ms", lambda c: c[1]["release"].pop("duration_ms")),
                ("overview-flick: the release has no duration", lambda c: c[1]["release"].update(duration_ms=0)),
                ("overview-flick: the release went to 0, expected 1",
                 lambda c: c[1]["release"].update(end_progress=0)),
                ("workspace-flick: settled at 0, not 1",
                 lambda c: c[3]["settled"].update(progress=0, container_x=0)),
                ("overview-flick: the overview settled hidden",
                 lambda c: c[1]["settled"].update(overview_visible=False)),
                ("workspace-flick: settled on workspace 0", lambda c: c[3]["settled"].update(active_workspace=0)),
                ("capture is malformed", lambda c: c[3].pop("settled"))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["cases"])
                self.assert_rejected(capture, message)

    def test_missing_capture_fields_are_rejected(self):
        for field in ("gnome_shell", "monitor", "input", "natural_scroll", "cases"):
            with self.subTest(field=field):
                capture = synthetic_capture()
                del capture[field]
                self.assert_rejected(capture, f"capture is missing {field}")
        self.assert_rejected([], "capture is malformed")

    def test_a_failed_capture_a_missing_frame_and_an_unknown_image_are_rejected(self):
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "overview-flick"},
                             "capture failed in overview-flick: fake boom")
        for frame in ("swipe-workspace-return-held-1.png", "swipe-overview-flick-settled.png"):
            with self.subTest(frame=frame):
                self.assert_rejected(synthetic_capture(), f"frame {frame} is missing", missing=frame)
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")


if __name__ == "__main__":
    unittest.main()
