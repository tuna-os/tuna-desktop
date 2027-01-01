#!/usr/bin/env python3
"""scripts/tuna-overview-hover-panel-reference on synthetic captures.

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

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-overview-hover-panel-reference"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "OVERVIEW-HOVER-PANEL-REFERENCE ", "OVERVIEW-HOVER-PANEL-RAW "
TITLE = "GNOME 51 overview hover"
TIMES = [0, 50, 100, 150, 200, 250]
NAMES = ["hover-enter", "hover-leave", "hover-enter-portrait", "hover-leave-portrait",
         "hover-enter-square", "hover-leave-square"]


PANEL = ["panel-overview-show", "panel-overview-hide"]


def synthetic_panel():
    """A made-up linear fade of 5000 ms, sampled every 100 ms for 6000 ms."""
    def direction(name, start, end):
        def at(t):
            return [round(start + (end - start) * min(t / 5000, 1))] * 3

        return {"name": name, "from": at(0), "to": at(5000),
                "samples": [{"t_ms": t, "color": at(t)} for t in range(10, 6000, 100)]}

    return {"slow_down_factor": 20, "backdrop": [204, 204, 204], "point": [320, 16],
            "directions": [direction(PANEL[0], 0, 204), direction(PANEL[1], 204, 0)]}


def synthetic_capture():
    """Made-up linear motion."""
    def direction(name, start, end, width=300, height=200):
        def at(progress):
            alpha = start + (end - start) * progress
            scale = 1 + alpha / 2550

            def actor(opacity, size):
                return {"visible": alpha > 0, "opacity": opacity, "paint_opacity": opacity,
                        "scale": [size, size], "rect": [100.123456, 200.123456, width * size, height * size]}

            return {"window": actor(255, scale) | {"visible": True},
                    "title": actor(alpha, 1), "close_button": actor(alpha, 1)}

        return {
            "name": name,
            "input": "pointer",
            "preview_size": [width, height],
            "transitions": [{"part": "title", "target": "Synthetic", "property": "opacity",
                             "duration_ms": 123, "mode": "MADE_UP", "delay_ms": 0, "since_ms": 0}],
            "samples": [{"t_ms": t, "png": f"{name}-{t}.png", **at(t / TIMES[-1])} for t in TIMES],
            "settled": {"png": f"{name}-settled.png", **at(1)},
        }

    return {"gnome_shell": "synthetic, not GNOME output", "monitor": "1280x800", "panel": synthetic_panel(),
            "directions": [direction("hover-enter", 0, 255), direction("hover-leave", 255, 0),
                           direction("hover-enter-portrait", 0, 255, 200, 300),
                           direction("hover-leave-portrait", 255, 0, 200, 300),
                           direction("hover-enter-square", 0, 255, 250, 250),
                           direction("hover-leave-square", 255, 0, 250, 250)]}


class OverviewHoverPanelReference(unittest.TestCase):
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
            (directory / "overview-hover-panel.json").write_text(json.dumps(capture))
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
        self.assertRegex(gnome["overview_hover_panel_js_sha256"], "^[0-9a-f]{64}$")
        self.assertEqual([d["name"] for d in reference["directions"]], NAMES)
        self.assertEqual([d["preview_size"] for d in reference["directions"]],
                         [[300, 200], [300, 200], [200, 300], [200, 300], [250, 250], [250, 250]])
        enter, leave = reference["directions"][:2]
        self.assertEqual(enter["transitions"], synthetic_capture()["directions"][0]["transitions"])
        self.assertEqual(enter["t_ms"], TIMES)
        self.assertEqual(enter["title"]["opacity"], [0, 51, 102, 153, 204, 255])
        self.assertEqual(enter["window"]["scale"][-1], [1.1, 1.1])
        self.assertEqual(enter["window"]["rect"][0], [100.1235, 200.1235, 300, 200])
        self.assertEqual(leave["settled"]["title"]["visible"], False)

        last = done.stdout.splitlines()[-1]
        self.assertEqual(json.loads(last.removeprefix(REFERENCE)), reference)
        self.assertEqual(json.loads(fenced), reference)
        (title, identity), *rest = self.notices(done)
        titles = [t.split(" (")[0] for t, _ in rest]
        self.assertEqual([title, *dict.fromkeys(titles)],
                         [TITLE, *(f"{TITLE}: {name}" for name in NAMES + ["panel"])])
        joined = ["".join(text for t, text in zip(titles, (x for _, x in rest)) if t == name)
                  for name in dict.fromkeys(titles)]
        self.assertEqual(json.loads(identity) | {"directions": [json.loads(t) for t in joined[:-1]],
                                                 "panel": json.loads(joined[-1])}, reference)

    def test_the_panel_series_is_published_as_columns(self):
        done, reference = self.distil(synthetic_capture())
        self.assertEqual(done.returncode, 0, done.stderr)
        panel = reference["panel"]
        self.assertEqual((panel["slow_down_factor"], panel["backdrop"], panel["point"]),
                         (20, [204, 204, 204], [320, 16]))
        self.assertEqual([d["name"] for d in panel["directions"]], PANEL)
        show = panel["directions"][0]
        self.assertEqual((show["from"], show["to"]), ([0, 0, 0], [204, 204, 204]))
        self.assertEqual((show["t_ms"][:2], show["color"][-1]), ([10, 110], [204, 204, 204]))
        self.assertEqual(len(show["t_ms"]), len(show["color"]))

    def test_one_byte_level_against_the_fade_is_allowed(self):
        capture = synthetic_capture()
        samples = capture["panel"]["directions"][0]["samples"]
        samples[20]["color"] = [c - 1 for c in samples[19]["color"]]
        done, _ = self.distil(capture)
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_bad_panel_series_is_rejected_and_the_hover_is_kept(self):
        def samples(panel, i=0):
            return panel["directions"][i]["samples"]

        def flat(panel):
            for s in samples(panel):
                s["color"] = [0, 0, 0]

        def jump(panel):
            for s in samples(panel):
                s["color"] = [0, 0, 0] if s["t_ms"] < 2500 else [204, 204, 204]

        def back(panel):
            samples(panel)[30]["color"] = [c - 2 for c in samples(panel)[29]["color"]]

        for message, change in (
                ("panel capture failed: fake boom", lambda p: p.update(error="fake boom")),
                ("panel: slow_down_factor is too small", lambda p: p.update(slow_down_factor=1)),
                ("panel: the backdrop is not light", lambda p: p.update(backdrop=[20, 20, 20])),
                ("panel: directions are", lambda p: p["directions"].pop()),
                ("panel-overview-show: the samples never move", flat),
                ("panel-overview-show: too few samples in the middle of the fade", jump),
                ("panel-overview-show: too few samples", lambda p: samples(p).__delitem__(slice(10, None))),
                ("panel-overview-hide: the samples end before the transition does",
                 lambda p: samples(p, 1).__delitem__(slice(40, None))),
                ("panel-overview-show: the samples start late",
                 lambda p: samples(p).__delitem__(slice(0, 20))),
                ("panel-overview-show: sample times do not increase",
                 lambda p: samples(p)[5].update(t_ms=samples(p)[4]["t_ms"])),
                ("panel-overview-show: the value moves against the fade", back),
                ("panel-overview-show: the last sample is not the settled value",
                 lambda p: [s.update(color=[min(c, 190) for c in s["color"]]) for s in samples(p)]),
                ("panel-overview-show: the overview end is not the backdrop",
                 lambda p: p["directions"][0].update(to=[100, 100, 100])),
                ("panel-overview-hide: the desktop end is too close to the backdrop",
                 lambda p: p["directions"][1].update(to=[150, 150, 150])),
                ("panel-overview-show: missing from", lambda p: p["directions"][0].pop("from")),
                ("panel is malformed", lambda p: p["directions"][0].pop("samples"))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["panel"])
                self.assert_panel_rejected(capture, message)
        capture = synthetic_capture()
        del capture["panel"]
        self.assert_panel_rejected(capture, "capture is missing panel")

    def assert_panel_rejected(self, capture, message):
        done, reference = self.distil(capture, "--publish", actions=True)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(message, done.stderr)
        self.assertNotIn("Traceback", done.stderr)
        self.assertEqual([d["name"] for d in reference["directions"]], NAMES)
        self.assertNotIn("panel", reference)
        self.assertNotIn(f"{TITLE}: panel", [t for t, _ in self.notices(done)])
        last = done.stdout.splitlines()[-1]
        self.assertEqual(json.loads(last.removeprefix(RAW)), capture)

    def test_each_direction_keeps_how_it_was_triggered(self):
        capture = synthetic_capture()
        capture["directions"][1]["input"] = "signal"
        done, reference = self.distil(capture)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual([d["input"] for d in reference["directions"]], ["pointer", "signal", "pointer", "pointer", "pointer", "pointer"])

    def test_without_publish_only_the_file_is_written(self):
        done, reference = self.distil(synthetic_capture(), actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIsNotNone(reference)
        self.assertNotIn(REFERENCE, done.stdout)
        self.assertEqual(self.notices(done), [])

    def test_missing_partial_or_static_directions_are_rejected(self):
        def still(part, field, value):
            return lambda d: [s[part].update({field: value}) for s in d[0]["samples"]]

        def landscape(records):
            for record in records:
                record["window"]["rect"] = [100, 200, 300, 200]

        for message, change in (
                ("directions are", lambda d: d.pop()),
                ("directions are", lambda d: d.pop(2)),
                ("directions are", lambda d: d.__delitem__(slice(4, None))),
                ("directions are", lambda d: d.__delitem__(slice(2, None))),
                ("hover-enter-portrait: the resting window is not taller than wide",
                 lambda d: landscape(d[2]["samples"])),
                ("hover-leave-portrait: the resting window is not taller than wide",
                 lambda d: landscape([d[3]["settled"]])),
                ("hover-leave-portrait: the resting window is not taller than wide",
                 lambda d: d[3]["settled"]["window"].update(rect=[100, 200, 300, 300])),
                ("hover-enter-square: the resting window is not square",
                 lambda d: d[4]["samples"][0]["window"].update(rect=[100, 200, 250, 300])),
                ("hover-leave-square: the resting window is not square",
                 lambda d: d[5]["settled"]["window"].update(rect=[100, 200, 300, 250])),
                ("hover-enter-portrait: settled with the overlay hidden",
                 lambda d: d[2]["settled"]["title"].update(visible=False)),
                ("hover-leave-portrait: settled with the overlay shown",
                 lambda d: d[3]["settled"]["title"].update(visible=True)),
                ("hover-enter: missing preview_size", lambda d: d[0].pop("preview_size")),
                ("hover-enter: missing input", lambda d: d[0].pop("input")),
                ("hover-leave: unknown input", lambda d: d[1].update(input="guess")),
                ("hover-enter: GNOME ran no transition", lambda d: d[0]["transitions"].clear()),
                ("hover-enter: samples at", lambda d: d[0]["samples"].pop(3)),
                ("hover-leave: samples at", lambda d: d[1]["samples"].pop()),
                ("hover-enter: window scale never moves", still("window", "scale", [1, 1])),
                ("hover-enter: title opacity never moves", still("title", "opacity", 255)),
                ("hover-enter: close_button opacity never moves", still("close_button", "opacity", 255)),
                ("hover-enter: transition: missing part", lambda d: d[0]["transitions"][0].pop("part")),
                ("hover-enter: transition: missing delay_ms", lambda d: d[0]["transitions"][0].pop("delay_ms")),
                ("hover-enter: transition of opacity has no duration",
                 lambda d: d[0]["transitions"][0].update(duration_ms=0)),
                ("hover-enter at 50 ms: missing png", lambda d: d[0]["samples"][1].pop("png")),
                ("hover-enter at 50 ms: missing title", lambda d: d[0]["samples"][1].pop("title")),
                ("hover-enter at 50 ms: missing close_button",
                 lambda d: d[0]["samples"][1].update(close_button=None)),
                ("hover-enter at 0 ms: window: missing scale",
                 lambda d: d[0]["samples"][0]["window"].pop("scale")),
                ("hover-enter at 0 ms: title: missing opacity",
                 lambda d: d[0]["samples"][0]["title"].pop("opacity")),
                ("hover-enter at 0 ms: window: missing rect",
                 lambda d: d[0]["samples"][0]["window"].update(rect=[None] * 4)),
                ("hover-leave: missing settled", lambda d: d[1].update(settled=None)),
                ("hover-enter: settled with the overlay hidden",
                 lambda d: d[0]["settled"]["title"].update(visible=False)),
                ("hover-leave: settled with the overlay shown",
                 lambda d: d[1]["settled"]["close_button"].update(visible=True)),
                ("capture is malformed", lambda d: d[1].pop("samples"))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["directions"])
                self.assert_rejected(capture, message)

    def test_a_failed_or_unidentified_capture_and_a_missing_frame_are_rejected(self):
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "hover-leave"},
                             "capture failed in hover-leave: fake boom")
        for field in ("gnome_shell", "monitor", "directions"):
            with self.subTest(field=field):
                capture = synthetic_capture()
                del capture[field]
                self.assert_rejected(capture, f"capture is missing {field}")
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")
        for frame in ("hover-enter-100.png", "hover-leave-settled.png", "hover-leave-portrait-50.png"):
            with self.subTest(frame=frame):
                self.assert_rejected(synthetic_capture(), f"frame {frame} is missing", missing=frame)


if __name__ == "__main__":
    unittest.main()
