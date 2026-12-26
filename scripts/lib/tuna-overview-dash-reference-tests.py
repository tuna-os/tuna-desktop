#!/usr/bin/env python3
"""scripts/tuna-overview-dash-reference on synthetic captures.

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

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-overview-dash-reference"
COMMITTED = Path(__file__).resolve().parents[2] / "tests/gnome-reference/overview-dash-reference.json"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "OVERVIEW-DASH-REFERENCE ", "OVERVIEW-DASH-RAW "
TITLE = "GNOME 51 overview dash"
DIRECTIONS = {  # name: (part, sample times, progress at time t)
    "dash-add": ("item", [0, 50, 100, 125, 150, 200], lambda t: t / 200),
    "dash-remove": ("item", [0, 50, 100, 125, 150, 200], lambda t: 1 - t / 200),
    "label-show": ("label", [0, 25, 50, 75, 100, 125, 150], lambda t: t / 150),
    "label-hide": ("label", [0, 25, 50, 75, 100], lambda t: 1 - t / 100),
    "placeholder-show": ("placeholder", [0, 50, 100, 125, 150, 200], lambda t: t / 200),
    "placeholder-hide": ("placeholder", [0, 50, 100, 125, 150, 200], lambda t: 1 - t / 200),
}
# The directions of run 51888072513, taken before the placeholder was sampled.
COMMITTED_DIRECTIONS = ["dash-add", "dash-remove", "label-show", "label-hide"]


def synthetic_capture():
    """Made-up linear motion."""
    def measure(progress, part, visible=True):
        record = {"visible": visible, "opacity": 255 * progress, "paint_opacity": 255 * progress,
                  "rect": [100.123456, 700.0, 80.0 * (progress if part != "label" else 1), 80.0]}
        if part != "label":
            record |= {"scale_x": progress, "scale_y": progress}
        return record

    def record(name, png, part, progress, settled=False):
        found = {"png": png, "icon_size": 64,
                 "neighbours": {"show-apps": [200.0 + 80 * progress, 700.0, 80.0, 80.0]}}
        gone = settled and name in ("dash-remove", "placeholder-hide")
        found[part] = None if gone else measure(progress, part, not (settled and name == "label-hide"))
        return found

    def direction(name, part, times, progress):
        properties = ("scale-x", "scale-y", "opacity") if part != "label" else ("opacity",)
        return ({"input": "pointer"} if part == "label" else {}) | {
            "name": name,
            "transitions": [{"part": part, "target": "Synthetic", "property": p, "duration_ms": 99,
                             "mode": "MADE_UP", "delay_ms": 0, "since_ms": 0} for p in properties],
            "samples": [{"t_ms": t, **record(name, f"{name}-{t}.png", part, progress(t))} for t in times],
            "settled": record(name, f"{name}-settled.png", part, progress(times[-1]), settled=True),
        }

    return {
        "gnome_shell": "synthetic, not GNOME output", "monitor": "1280x800",
        "directions": [direction(name, *d) for name, d in DIRECTIONS.items()],
    }


class OverviewDashReference(unittest.TestCase):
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
            (directory / "overview-dash.json").write_text(json.dumps(capture))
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
        self.assertEqual(reference["gnome"]["image"][:2], ["image", "sha256:synthetic"])
        self.assertRegex(reference["gnome"]["overview_dash_js_sha256"], "^[0-9a-f]{64}$")
        directions = {d["name"]: d for d in reference["directions"]}
        self.assertEqual(list(directions), list(DIRECTIONS))
        add = directions["dash-add"]
        self.assertEqual(add["t_ms"], DIRECTIONS["dash-add"][1])
        self.assertEqual(add["item"]["scale_x"], [0.0, 0.25, 0.5, 0.625, 0.75, 1.0])
        self.assertEqual(add["item"]["rect"][-1], [100.1235, 700.0, 80.0, 80.0])
        self.assertEqual(add["neighbours"]["show-apps"][2], [240.0, 700.0, 80.0, 80.0])
        self.assertIsNone(directions["dash-remove"]["settled"]["item"])
        self.assertEqual(directions["label-show"]["label"]["opacity"][-1], 255)
        self.assertEqual(directions["label-show"]["input"], "pointer")
        self.assertEqual(directions["placeholder-show"]["placeholder"]["scale_x"], add["item"]["scale_x"])
        self.assertIsNone(directions["placeholder-hide"]["settled"]["placeholder"])
        self.assertNotIn("input", directions["placeholder-show"])
        self.assertNotIn("input", add)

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
        parts = [(t, text) for t, text in self.notices(done) if "dash-add" in t]
        self.assertGreater(len(parts), 1)
        self.assertEqual(json.loads("".join(text for _, text in parts)), reference["directions"][0])

    def test_an_incomplete_capture_is_rejected(self):
        def every(direction, value):
            for sample in direction["samples"]:
                sample["label"]["opacity"] = value

        for message, change in (
                ("directions are", lambda d: d["directions"].pop()),
                ("capture failed in dash-add: boom", lambda d: d.update(error="boom", stage="dash-add")),
                ("no scale-x transition of item", lambda d: d["directions"][0]["transitions"].pop(0)),
                ("has no duration", lambda d: d["directions"][0]["transitions"][0].update(duration_ms=0)),
                ("ends after the last sample", lambda d: d["directions"][3]["transitions"][0].update(duration_ms=101)),
                ("samples at", lambda d: d["directions"][2]["samples"].pop()),
                ("missing item", lambda d: d["directions"][0]["samples"][1].pop("item")),
                ("missing scale_x", lambda d: d["directions"][0]["samples"][1]["item"].pop("scale_x")),
                ("missing rect", lambda d: d["directions"][2]["samples"][1]["label"].pop("rect")),
                ("the label never fades", lambda d: every(d["directions"][2], 255)),
                ("missing neighbours", lambda d: d["directions"][0]["samples"][1].pop("neighbours")),
                ("neighbours change", lambda d: d["directions"][0]["samples"][1]["neighbours"].update(extra=[0, 0, 1, 1])),
                ("the icon size changes", lambda d: d["directions"][0]["samples"][1].update(icon_size=48)),
                ("the removed item is still there",
                 lambda d: d["directions"][1]["settled"].update(item=d["directions"][1]["samples"][0]["item"])),
                ("differs from settled", lambda d: d["directions"][0]["settled"]["item"].update(opacity=1)),
                ("the label is still shown",
                 lambda d: d["directions"][3]["settled"]["label"].update(visible=True)),
                ("missing settled", lambda d: d["directions"][0].pop("settled")),
                ("label-show: missing input", lambda d: d["directions"][2].pop("input")),
                ("label-hide: unknown input 'guess'", lambda d: d["directions"][3].update(input="guess")),
                ("directions are", lambda d: d["directions"].pop(4)),
                ("missing placeholder", lambda d: d["directions"][4]["samples"][1].pop("placeholder")),
                ("no scale-x transition of placeholder",
                 lambda d: d["directions"][4]["transitions"].pop(0)),
                # The dash's own window-drag fade is not the placeholder's transition.
                ("no opacity transition of placeholder",
                 lambda d: d["directions"][5]["transitions"][2].update(part="other", target="Dash")),
                ("the removed item is still there",
                 lambda d: d["directions"][5]["settled"].update(
                     placeholder=d["directions"][5]["samples"][0]["placeholder"]))):
            with self.subTest(message):
                capture = synthetic_capture()
                change(capture)
                self.assert_rejected(capture, message)

    def test_a_missing_frame_or_image_identity_is_rejected(self):
        self.assert_rejected(synthetic_capture(), "frame dash-add-50.png is missing", missing="dash-add-50.png")
        self.assert_rejected(synthetic_capture(), "no image identity", image="nothing\n")


class CommittedReference(unittest.TestCase):
    """The measured GNOME 51 reference, once it is in the repository."""

    def test_it_is_a_complete_gnome_51_capture(self):
        if not COMMITTED.exists():
            self.skipTest(f"{COMMITTED.name} is not committed yet (run 51888072513)")
        reference = json.loads(COMMITTED.read_text())
        self.assertRegex(reference["gnome"]["gnome_shell"], r"^51\.")
        image = reference["gnome"]["image"]
        self.assertEqual(image[0], "image")
        self.assertTrue(image[1])
        self.assertEqual([d["name"] for d in reference["directions"]], COMMITTED_DIRECTIONS)
        for direction in reference["directions"]:
            with self.subTest(direction["name"]):
                part, times, _ = DIRECTIONS[direction["name"]]
                self.assertTrue(direction["transitions"])
                self.assertEqual(direction["t_ms"], times)
                for values in direction[part].values():
                    self.assertEqual(len(values), len(times))


if __name__ == "__main__":
    unittest.main()
