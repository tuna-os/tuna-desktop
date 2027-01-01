#!/usr/bin/env python3
"""scripts/tuna-overview-thumbnails-reference on synthetic captures.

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

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-overview-thumbnails-reference"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "OVERVIEW-THUMBNAILS-REFERENCE ", "OVERVIEW-THUMBNAILS-RAW "
TITLE = "GNOME 51 overview thumbnails"
TIMES = [0, 50, 100, 150, 200, 250, 300, 350, 400, 450]
STRIP_TIMES = [*TIMES, 500, 550, 600]


def dot_transitions():
    """The panel dot's, as GNOME ran them beside every direction (capture run 53132900115)."""
    return [{"target": "Gjs_ui_panel_WorkspaceDot", "property": p, "duration_ms": 500,
             "mode": "EASE_OUT_CUBIC", "delay_ms": 0, "since_ms": 0} for p in ("scale-x", "scale-y")]


def synthetic_capture():
    """Made-up linear motion."""
    def actor(x):
        return {"visible": True, "opacity": 255, "paint_opacity": 255, "rect": [x, 20.123456, 64.0, 40.0]}

    def thumbnail(ident, moved):
        return actor(100.0 * ident) | {"id": ident, "collapse_fraction": moved, "slide_position": moved}

    def direction(name, ids, gone):
        def record(progress, present):
            moved = 1 - progress if name == "thumbnail-add" else progress
            return {"n_workspaces": len(present), "strip": actor(400.123456),
                    "thumbnails": [thumbnail(i, moved if i == gone else 0) for i in present]}

        kept = ids if name == "thumbnail-add" else [i for i in ids if i != gone]
        samples = [{"t_ms": t, "png": f"{name}-{t}.png", **record(min(t / 400, 1), ids if t < 400 else kept)}
                   for t in TIMES]
        return {
            "name": name,
            "transitions": [{"target": "Synthetic", "property": p, "duration_ms": 123, "mode": "MADE_UP",
                             "delay_ms": 0, "since_ms": 0} for p in ("slide-position", "collapse-fraction")]
            + dot_transitions(),
            "samples": samples,
            "settled": {"png": f"{name}-settled.png",
                        **record(1 if name == "thumbnail-add" else 0, kept)},
        }

    def strip_direction(name):
        appear = name == "strip-appear"

        def record(progress):
            shown = progress if appear else 1 - progress
            visible = appear or progress < 1
            # A hidden actor may have no place: its rectangle is then null.
            strip = actor(400.0) | {"visible": visible, "expand_fraction": shown,
                                    "rect": [0, 20, 1280, 60 * shown] if visible else [None] * 4}
            previews = [actor(10.0) | {"id": 7, "workspace": 0},
                        actor(700.0 + shown) | {"id": 8, "workspace": int(appear)}]
            return {"n_workspaces": 3 if appear else 2, "strip": strip,
                    "thumbnails": [thumbnail(1, 0)] if visible and shown else [],
                    "card": actor(200.0) | {"rect": [200, 100 + 40 * shown, 800, 500]},
                    "previews": previews}

        return {
            "name": name,
            "transitions": [{"target": "Synthetic", "property": "expand-fraction", "duration_ms": 123,
                             "mode": "MADE_UP", "delay_ms": 0, "since_ms": 0},
                            {"target": "Synthetic", "property": "allocation", "duration_ms": 123,
                             "mode": "MADE_UP", "delay_ms": 0, "since_ms": 0}, *dot_transitions()],
            "samples": [{"t_ms": t, "png": f"{name}-{t}.png", **record(min(t / 250, 1))} for t in STRIP_TIMES],
            "settled": {"png": f"{name}-settled.png", **record(1)},
        }

    return {
        "gnome_shell": "synthetic, not GNOME output", "monitor": "1280x800",
        "directions": [direction("thumbnail-add", [1, 2, 3, 4], 4),
                       direction("thumbnail-collapse", [1, 2, 3, 4], 2),
                       strip_direction("strip-appear"), strip_direction("strip-disappear")],
    }


class OverviewThumbnailsReference(unittest.TestCase):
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
            (directory / "overview-thumbnails.json").write_text(json.dumps(capture))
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
        self.assertRegex(gnome["overview_thumbnails_js_sha256"], "^[0-9a-f]{64}$")
        directions = {d["name"]: d for d in reference["directions"]}
        self.assertEqual(list(directions),
                         ["thumbnail-add", "thumbnail-collapse", "strip-appear", "strip-disappear"])
        collapse = directions["thumbnail-collapse"]
        self.assertEqual(collapse["t_ms"], TIMES)
        for name in ("strip-appear", "strip-disappear"):
            self.assertEqual(directions[name]["t_ms"], STRIP_TIMES)
            self.assertIn(dot_transitions()[0], directions[name]["transitions"])
        self.assertEqual(collapse["n_workspaces"], [4] * 8 + [3] * 2)
        self.assertEqual(collapse["strip"]["rect"][0], [400.1235, 20.1235, 64.0, 40.0])
        # One list per thumbnail and value; null once GNOME destroyed it.
        gone = next(t for t in collapse["thumbnails"] if t["id"] == 2)
        self.assertEqual(gone["slide_position"][4], 0.5)
        self.assertIsNone(gone["rect"][8])
        self.assertEqual(len(collapse["settled"]["thumbnails"]), 3)

        last = done.stdout.splitlines()[-1]
        self.assertEqual(json.loads(last.removeprefix(REFERENCE)), reference)
        self.assertEqual(json.loads(fenced), reference)
        (title, identity), *rest = self.notices(done)
        self.assertEqual([title, *(t for t, _ in rest)], [TITLE, *(f"{TITLE}: {name}" for name in directions)])
        self.assertEqual(json.loads(identity) | {"directions": [json.loads(text) for _, text in rest]}, reference)

    def test_the_strip_directions_keep_a_hidden_strip_cards_and_previews(self):
        capture = synthetic_capture()
        capture["directions"][3]["samples"][-1]["strip"] = None
        done, reference = self.distil(capture)
        self.assertEqual(done.returncode, 0, done.stderr)
        _, _, appear, disappear = reference["directions"]
        self.assertEqual(appear["strip"]["expand_fraction"][:2], [0, 0.2])
        self.assertEqual(appear["strip"]["rect"][0], [0, 20, 1280, 0])
        self.assertEqual(appear["thumbnails"][0]["rect"][0], None)
        self.assertEqual(appear["card"]["rect"][-1], [200, 140, 800, 500])
        self.assertEqual([(p["id"], p["workspace"][-1]) for p in appear["previews"]], [(7, 0), (8, 1)])
        self.assertEqual(disappear["strip"]["visible"][-2:], [False, None])
        self.assertIsNone(disappear["strip"]["rect"][-2])

    def test_incomplete_strip_directions_are_rejected(self):
        def still(direction):
            for sample in direction["samples"]:
                sample["strip"] = direction["settled"]["strip"]

        for message, change in (
                ("directions are", lambda d: d.pop(2)),
                ("directions are", lambda d: d.pop(3)),
                ("strip-appear: GNOME ran no transition", lambda d: d[2]["transitions"].clear()),
                ("strip-appear: GNOME ran no expand-fraction transition",
                 lambda d: d[2]["transitions"][0].update(property="opacity")),
                ("strip-disappear: GNOME ran no allocation transition",
                 lambda d: d[3]["transitions"].pop(1)),
                ("strip-disappear: samples at", lambda d: d[3]["samples"].pop(3)),
                ("strip-disappear: missing settled", lambda d: d[3].update(settled=None)),
                ("strip-appear at 50 ms: missing png", lambda d: d[2]["samples"][1].pop("png")),
                ("strip-appear at 50 ms: missing card", lambda d: d[2]["samples"][1].update(card=None)),
                ("strip-appear at 50 ms: missing previews", lambda d: d[2]["samples"][1].update(previews=[])),
                ("strip-appear at 50 ms: missing thumbnails",
                 lambda d: d[2]["samples"][1].pop("thumbnails")),
                ("strip-appear at 50 ms: strip: missing rect",
                 lambda d: d[2]["samples"][1]["strip"].update(rect=[None] * 4)),
                ("strip-appear: the strip never changes", lambda d: still(d[2])),
                ("strip-appear: a transition ends after the last sample",
                 lambda d: d[2]["transitions"][0].update(since_ms=500)),
                ("strip-disappear: a transition ends after the last sample",
                 lambda d: d[3]["transitions"][-1].update(duration_ms=601)),
                # Run 53132900115 stopped at 450 ms, before the dot finished.
                ("strip-appear: samples at", lambda d: d[2].update(samples=d[2]["samples"][:len(TIMES)])),
                ("strip-appear: the last sample differs from settled",
                 lambda d: d[2]["samples"][-1]["strip"].update(expand_fraction=0.9)),
                ("strip-appear: the last sample differs from settled",
                 lambda d: d[2]["samples"][-1]["card"].update(rect=[200, 130, 800, 500])),
                ("strip-disappear: the last sample differs from settled",
                 lambda d: d[3]["samples"][-1]["previews"].pop()),
                ("strip-disappear: settled with the strip visible",
                 lambda d: d[3]["settled"].update(strip=d[2]["settled"]["strip"])),
                ("strip-appear: settled with 2 workspaces",
                 lambda d: d[2]["settled"].update(n_workspaces=2))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["directions"])
                self.assert_rejected(capture, message)

    def test_a_missing_strip_frame_is_rejected(self):
        for frame in ("strip-appear-300.png", "strip-disappear-settled.png"):
            with self.subTest(frame=frame):
                self.assert_rejected(synthetic_capture(), f"frame {frame} is missing", missing=frame)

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
        parts = [(t, text) for t, text in self.notices(done) if "thumbnail-add" in t]
        self.assertGreater(len(parts), 1)
        self.assertEqual(json.loads("".join(text for _, text in parts)), reference["directions"][0])

    def test_missing_samples_transitions_or_values_are_rejected(self):
        def every(direction, **values):
            for sample in direction["samples"]:
                sample["thumbnails"][-1].update(values)

        for message, change in (
                ("directions are", lambda d: d.pop()),
                ("thumbnail-add: GNOME ran no transition", lambda d: d[0]["transitions"].clear()),
                ("thumbnail-add: GNOME ran no slide-position transition",
                 lambda d: d[0]["transitions"].pop(0)),
                ("thumbnail-collapse: GNOME ran no collapse-fraction transition",
                 lambda d: d[1]["transitions"].pop(1)),
                ("thumbnail-add: samples at", lambda d: d[0]["samples"].pop(3)),
                ("thumbnail-collapse: samples at", lambda d: d[1]["samples"].pop()),
                ("thumbnail-add: the thumbnails never move",
                 lambda d: every(d[0], slide_position=0, collapse_fraction=0)),
                ("thumbnail-add: transition: missing delay_ms", lambda d: d[0]["transitions"][0].pop("delay_ms")),
                ("thumbnail-add: transition of slide-position has no duration",
                 lambda d: d[0]["transitions"][0].update(duration_ms=0)),
                ("thumbnail-add at 50 ms: missing png", lambda d: d[0]["samples"][1].pop("png")),
                ("thumbnail-add at 50 ms: missing strip", lambda d: d[0]["samples"][1].update(strip=None)),
                ("thumbnail-add at 50 ms: missing thumbnails",
                 lambda d: d[0]["samples"][1].update(thumbnails=[])),
                ("thumbnail-add at 0 ms: thumbnail: missing slide_position",
                 lambda d: d[0]["samples"][0]["thumbnails"][0].pop("slide_position")),
                ("thumbnail-add at 0 ms: thumbnail: missing rect",
                 lambda d: d[0]["samples"][0]["thumbnails"][0].update(rect=[None] * 4)),
                ("thumbnail-collapse: missing settled", lambda d: d[1].update(settled=None)),
                ("thumbnail-collapse: settled with 4 thumbnails",
                 lambda d: d[1]["settled"].update(thumbnails=d[1]["samples"][0]["thumbnails"])),
                ("thumbnail-add: the slide-position transition ends after the last sample",
                 lambda d: d[0]["transitions"][0].update(since_ms=400)),
                ("thumbnail-add: the last sample differs from settled",
                 lambda d: d[0]["samples"][-1]["thumbnails"][-1].update(slide_position=0.25)),
                ("thumbnail-collapse: the last sample differs from settled",
                 lambda d: d[1]["samples"][-1].update(thumbnails=d[1]["samples"][0]["thumbnails"])),
                ("capture is malformed", lambda d: d[1].pop("samples"))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["directions"])
                self.assert_rejected(capture, message)

    def test_a_failed_or_unidentified_capture_and_a_missing_frame_are_rejected(self):
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "thumbnail-add"},
                             "capture failed in thumbnail-add: fake boom")
        for field in ("gnome_shell", "monitor", "directions"):
            with self.subTest(field=field):
                capture = synthetic_capture()
                del capture[field]
                self.assert_rejected(capture, f"capture is missing {field}")
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")
        for frame in ("thumbnail-add-300.png", "thumbnail-collapse-settled.png"):
            with self.subTest(frame=frame):
                self.assert_rejected(synthetic_capture(), f"frame {frame} is missing", missing=frame)


if __name__ == "__main__":
    unittest.main()
