#!/usr/bin/env python3
"""scripts/tuna-overview-drag-reference on synthetic captures.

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

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-overview-drag-reference"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "OVERVIEW-DRAG-REFERENCE ", "OVERVIEW-DRAG-RAW "
TITLE = "GNOME 51 overview drag"
TIMES = [0, 50, 100, 125, 150, 200, 250, 300]
REVERT_TIMES = [0, 125, 250, 375, 500, 625, 750, 813, 875, 900]


def synthetic_capture():
    """Made-up linear motion."""
    def actor(x, opacity=255):
        return {"visible": True, "opacity": opacity, "paint_opacity": opacity,
                "rect": [x, 20.123456, 64.0, 40.0]}

    def direction(name, flag):
        revert = name == "drag-revert"
        times = REVERT_TIMES if revert else TIMES

        def record(progress):
            moved = progress if name == "drag-begin" else 1 - progress
            if revert:
                # Put back at once; its opacity fades in over 750 ms, then the dash fades back.
                return {"drag_actor": actor(100.0, 255 * min(progress, 1)), "source_preview": actor(100.0),
                        "dash": actor(300.0, 128 + 127 * min(max(progress - 1, 0), 1)), "strip": actor(400.123456)}
            return {"drag_actor": actor(100.123456 + 50 * moved, 100 if name == "drag-begin" else 100 + 155 * progress),
                    "source_preview": actor(100.0), "dash": actor(300.0, 255 - 127 * moved),
                    "strip": actor(400.123456)}

        def progress(t):
            return min(t / 750, 1) + max(t - 750, 0) / 125 if revert else min(t / 250, 1)

        return {
            "name": name, "in_drag": flag == "in_drag", "cancelled": flag == "cancelled",
            "reverted": flag == "reverted",
            "transitions": [{"part": part, "target": "Synthetic", "property": p, "duration_ms": 750 if revert else 123,
                             "mode": "MADE_UP", "delay_ms": 0, "since_ms": 0}
                            for part, p in (("drag_actor", "scale-x"), ("drag_actor", "opacity"),
                                            ("dash", "opacity"))],
            "samples": [{"t_ms": t, "png": f"{name}-{t}.png", **record(progress(t))} for t in times],
            "settled": {"png": f"{name}-settled.png", **record(2 if revert else 1)},
        }

    return {
        "gnome_shell": "synthetic, not GNOME output", "monitor": "1280x800",
        "directions": [direction("drag-begin", "in_drag"), direction("drag-cancel", "cancelled"),
                       direction("drag-revert", "reverted")],
    }


class OverviewDragReference(unittest.TestCase):
    def distil(self, capture, *args, missing=None, image=IMAGE, actions=False, summary=None):
        """Run the distiller; return the process and the reference, if any."""
        env = {k: v for k, v in os.environ.items() if k not in ("GITHUB_ACTIONS", "GITHUB_STEP_SUMMARY")}
        if actions:
            env["GITHUB_ACTIONS"] = "true"
        if summary:
            env["GITHUB_STEP_SUMMARY"] = str(summary)
        with tempfile.TemporaryDirectory() as tmp:
            directory, out = Path(tmp) / "capture", Path(tmp) / "reference.json"
            directory.mkdir()
            (directory / "overview-drag.json").write_text(json.dumps(capture))
            (directory / "image.txt").write_text(image)
            for direction in synthetic_capture()["directions"]:
                for frame in (*direction["samples"], direction["settled"]):
                    if frame["png"] != missing:
                        (directory / frame["png"]).write_bytes(b"synthetic")
            done = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "--capture", str(directory), "--out", str(out), *args],
                capture_output=True, text=True, env=env)
            return done, json.loads(out.read_text()) if out.exists() else None

    def notices(self, done):
        """Each notice's title and text, unescaped as GitHub does."""
        found = []
        for line in done.stdout.splitlines():
            if line.startswith("::"):
                title, text = line.removeprefix("::notice title=").split("::", 1)
                self.assertLess(len(text), 4096)
                found.append((title, text.replace("%25", "%")))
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

    def test_a_complete_capture_is_distilled_and_published(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            done, reference = self.distil(synthetic_capture(), "--publish", actions=True, summary=summary)
            self.assertEqual(done.returncode, 0, done.stderr)
            fenced = summary.read_text().split("```json\n")[1].split("```")[0]
        gnome = reference["gnome"]
        self.assertEqual(gnome["image"][:2], ["image", "sha256:synthetic"])
        self.assertRegex(gnome["overview_drag_js_sha256"], "^[0-9a-f]{64}$")
        directions = {d["name"]: d for d in reference["directions"]}
        self.assertEqual(list(directions), ["drag-begin", "drag-cancel", "drag-revert"])
        begin = directions["drag-begin"]
        self.assertEqual(begin["t_ms"], TIMES)
        self.assertEqual(begin["dash"]["opacity"][3], 191.5)
        self.assertEqual(begin["strip"]["rect"][0], [400.1235, 20.1235, 64.0, 40.0])
        self.assertEqual(begin["settled"]["dash"]["opacity"], 128)
        revert = directions["drag-revert"]
        self.assertEqual(revert["t_ms"], REVERT_TIMES)
        self.assertEqual(revert["drag_actor"]["opacity"][0], 0)
        self.assertEqual(revert["dash"]["opacity"][-1], 255)

        last = done.stdout.splitlines()[-1]
        self.assertEqual(json.loads(last.removeprefix(REFERENCE)), reference)
        self.assertEqual(json.loads(fenced), reference)
        (title, identity), *rest = self.notices(done)
        self.assertEqual([title, *(t for t, _ in rest)], [TITLE, *(f"{TITLE}: {name}" for name in directions)])
        self.assertEqual(json.loads(identity) | {"directions": [json.loads(text) for _, text in rest]}, reference)

    def test_without_publish_only_the_file_is_written(self):
        done, reference = self.distil(synthetic_capture(), actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIsNotNone(reference)
        self.assertNotIn(REFERENCE, done.stdout)
        self.assertEqual(self.notices(done), [])

    def test_a_direction_too_long_for_a_notice_continues_in_the_next(self):
        capture = synthetic_capture()
        capture["directions"][0]["transitions"] *= 40
        done, reference = self.distil(capture, "--publish", actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        parts = [(t, text) for t, text in self.notices(done) if "drag-begin" in t]
        self.assertGreater(len(parts), 1)
        self.assertEqual(json.loads("".join(text for _, text in parts)), reference["directions"][0])

    def test_an_incomplete_capture_is_rejected(self):
        def every(direction, actor, **values):
            for sample in direction["samples"]:
                sample[actor].update(values)

        for message, change in (
                ("directions are", lambda d: d.pop()),
                ("drag-begin: the drag was not started", lambda d: d[0].update(in_drag=False)),
                ("drag-cancel: the drag was not cancelled", lambda d: d[1].update(cancelled=False)),
                ("drag-begin: GNOME ran no scale-x transition of drag_actor",
                 lambda d: d[0]["transitions"].pop(0)),
                ("drag-cancel: GNOME ran no opacity transition of drag_actor",
                 lambda d: d[1]["transitions"].pop(1)),
                ("drag-cancel: GNOME ran no opacity transition of dash", lambda d: d[1]["transitions"].pop()),
                ("drag-begin: samples at", lambda d: d[0]["samples"].pop(3)),
                ("drag-begin: the dragged preview never moves",
                 lambda d: every(d[0], "drag_actor", rect=[1, 2, 3, 4])),
                ("drag-begin: the dash never fades", lambda d: every(d[0], "dash", opacity=128)),
                ("drag-begin: transition: missing delay_ms", lambda d: d[0]["transitions"][0].pop("delay_ms")),
                ("drag-begin: transition of scale-x has no duration",
                 lambda d: d[0]["transitions"][0].update(duration_ms=0)),
                ("drag-begin at 50 ms: missing png", lambda d: d[0]["samples"][1].pop("png")),
                ("drag-begin at 50 ms: missing strip", lambda d: d[0]["samples"][1].update(strip=None)),
                ("drag-begin at 0 ms: dash: missing paint_opacity",
                 lambda d: d[0]["samples"][0]["dash"].pop("paint_opacity")),
                ("drag-begin at 0 ms: source_preview: missing rect",
                 lambda d: d[0]["samples"][0]["source_preview"].update(rect=[None] * 4)),
                ("drag-revert: the drag was not reverted", lambda d: d[2].update(reverted=False)),
                ("drag-revert: GNOME ran no opacity transition of dash",
                 lambda d: d[2]["transitions"].pop()),
                ("drag-revert: samples at", lambda d: d[2].update(samples=d[2]["samples"][:6])),
                ("drag-revert: the dragged preview never fades",
                 lambda d: every(d[2], "drag_actor", opacity=255)),
                ("drag-revert: the dash never fades", lambda d: every(d[2], "dash", opacity=128)),
                ("drag-revert: the opacity transition ends after the last sample",
                 lambda d: d[2]["transitions"][1].update(since_ms=200)),
                ("drag-cancel: missing settled", lambda d: d[1].update(settled=None)),
                ("drag-cancel: the scale-x transition ends after the last sample",
                 lambda d: d[1]["transitions"][0].update(since_ms=250)),
                ("drag-cancel: the last sample differs from settled",
                 lambda d: d[1]["samples"][-1]["dash"].update(opacity=200)),
                ("capture is malformed", lambda d: d[1].pop("samples"))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["directions"])
                self.assert_rejected(capture, message)

    def test_a_failed_or_unidentified_capture_and_a_missing_frame_are_rejected(self):
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "drag-begin"},
                             "capture failed in drag-begin: fake boom")
        for field in ("gnome_shell", "monitor", "directions"):
            with self.subTest(field=field):
                capture = synthetic_capture()
                del capture[field]
                self.assert_rejected(capture, f"capture is missing {field}")
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")
        for frame in ("drag-begin-300.png", "drag-cancel-settled.png", "drag-revert-900.png"):
            with self.subTest(frame=frame):
                self.assert_rejected(synthetic_capture(), f"frame {frame} is missing", missing=frame)


if __name__ == "__main__":
    unittest.main()
