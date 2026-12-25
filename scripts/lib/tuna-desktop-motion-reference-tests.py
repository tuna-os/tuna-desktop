#!/usr/bin/env python3
"""scripts/tuna-desktop-motion-reference on synthetic captures.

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

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-desktop-motion-reference"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "DESKTOP-MOTION-REFERENCE ", "DESKTOP-MOTION-RAW "
TITLE = "GNOME 51 desktop transitions"
FAMILIES = ["flash-screen", "flash-area", "wallpaper", "ripples"]


def synthetic_capture():
    """Made-up linear motion, with durations unlike GNOME's or Tuna Desktop's."""
    def transition(actor, prop, duration, delay=0):
        return {"actor": actor, "property": prop, "duration_ms": duration, "delay_ms": delay, "mode": "LINEAR"}

    def family(name, delays, transitions, actors, **extra):
        return {"trigger": "made up", **extra, "transitions": transitions,
                "samples": [{"t_ms": t, "png": f"desktop-{name}-{t:04}.png", "actors": actors(t)} for t in delays]}

    def flash(name, area):
        return family(name, (0, 125, 250, 375, 500), [transition("flash", "opacity", 400)],
                      lambda t: {"flash": {"opacity": max(0, 200 - t // 2), "color": [1, 2, 3, 255],
                                           "position": area[:2], "size": area[2:]}}, area=area)

    delays = {"ring1": 0, "ring2": 70, "ring3": 300}

    def rings(t):
        def ring(delay):
            part = min(max(t - delay, 0) / 900, 1)
            return {"opacity": round(200 * (1 - part)), "scale": [part * 1.23456789] * 2, "position": [0, 0]}
        return {name: ring(delay) for name, delay in delays.items()}

    return {
        "gnome_shell": "51.synthetic", "monitor": "1280x800",
        "families": {
            "flash-screen": flash("flash-screen", [0, 0, 1280, 800]),
            "flash-area": flash("flash-area", [10, 20, 30, 40]),
            "wallpaper": family("wallpaper", (0, 250, 500, 750, 1000), [transition("outgoing", "opacity", 750)],
                                lambda t: {"outgoing": {"opacity": max(0, 225 - t * 3 // 10)},
                                           "incoming": {"opacity": 254}}, **{"from": "a", "to": "b"}),
            "ripples": family("ripples", (0, 50, 100, 200, 350, 500, 700, 830, 1050, 1200, 1350),
                              [transition(ring, prop, 900, delay) for ring, delay in delays.items()
                               for prop in ("opacity", "scale-x", "scale-y")], rings),
        },
    }


class DesktopMotionReference(unittest.TestCase):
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
            (directory / "desktop-motion.json").write_text(json.dumps(capture))
            (directory / "image.txt").write_text(image)
            for family in synthetic_capture()["families"].values():
                for sample in family["samples"]:
                    if sample["png"] != missing:
                        (directory / sample["png"]).write_bytes(b"synthetic")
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
                self.assertLessEqual(len(text), 4096, title)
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
        self.assertEqual(json.dumps(json.loads(last.removeprefix(RAW))), json.dumps(capture))

    def test_a_complete_capture_keeps_timing_and_what_was_drawn(self):
        done, reference = self.distil(synthetic_capture())
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertNotIn(REFERENCE, done.stdout)
        gnome, families = reference["gnome"], reference["families"]
        self.assertEqual(gnome["gnome_shell"], "51.synthetic")
        self.assertEqual(gnome["image"][:2], ["image", "sha256:synthetic"])
        self.assertRegex(gnome["desktop_motion_js_sha256"], "^[0-9a-f]{64}$")
        self.assertEqual(list(families), FAMILIES)
        self.assertEqual(families["flash-area"]["area"], [10, 20, 30, 40])
        self.assertEqual(families["flash-area"]["samples"][2], {
            "t_ms": 250, "flash": {"opacity": 75, "color": [1, 2, 3, 255], "position": [10, 20], "size": [30, 40]}})
        self.assertEqual(families["wallpaper"]["transitions"], [
            {"actor": "outgoing", "property": "opacity", "duration_ms": 750, "delay_ms": 0, "mode": "LINEAR"}])
        self.assertEqual(families["wallpaper"]["samples"][1],
                         {"t_ms": 250, "outgoing": {"opacity": 150}, "incoming": {"opacity": 254}})
        self.assertEqual(families["ripples"]["samples"][-1]["ring3"],
                         {"opacity": 0, "scale": [1.23457, 1.23457], "position": [0, 0]})

    def test_publish_prints_the_reference_notices_and_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            done, reference = self.distil(synthetic_capture(), "--publish", actions=True, summary=summary)
            self.assertEqual(done.returncode, 0, done.stderr)
            text = summary.read_text()
        self.assertEqual(json.loads(text.split("```json\n")[1].split("```")[0]), reference)
        self.assertEqual(json.loads(done.stdout.splitlines()[-1].removeprefix(REFERENCE)), reference)
        (title, identity), *families = self.notices(done)
        self.assertEqual((title, identity), (TITLE, {"gnome": reference["gnome"]}))
        self.assertEqual(families, [(f"{TITLE}: {name}", reference["families"][name]) for name in FAMILIES])
        # Outside Actions, only the log line.
        done, _ = self.distil(synthetic_capture(), "--publish")
        self.assertNotIn("::", done.stdout)
        self.assertTrue(done.stdout.splitlines()[-1].startswith(REFERENCE))

    def test_incomplete_or_implausible_families_are_rejected(self):
        def ring(f, name, sample):
            return f["ripples"]["samples"][sample]["actors"][name]

        def opacity(f, family, actor, *levels):
            for sample, level in zip(f[family]["samples"], levels):
                sample["actors"][actor]["opacity"] = level

        for message, change in (
                ("families are", lambda f: f.pop("wallpaper")),
                ("ripples: fake", lambda f: f["ripples"].update(error="fake")),
                ("flash-area: sampled at [0, 125, 375, 500] ms", lambda f: f["flash-area"]["samples"].pop(2)),
                ("ripples: sampled at", lambda f: f["ripples"]["samples"].pop()),
                ("opacity is nan, not a finite number", lambda f: opacity(f, "wallpaper", "outgoing", float("nan"))),
                ("opacity is None, not a finite number", lambda f: opacity(f, "wallpaper", "incoming", None)),
                ("ripples ring2 at 100 ms: scale is inf",
                 lambda f: ring(f, "ring2", 2).update(scale=[1, float("inf")])),
                ("ripples ring2 at 100 ms: position is None", lambda f: ring(f, "ring2", 2).pop("position")),
                ("ripples ring3 at 0 ms: not recorded", lambda f: f["ripples"]["samples"][0]["actors"].pop("ring3")),
                ("opacity or color is outside 0 to 255", lambda f: opacity(f, "flash-screen", "flash", 300)),
                ("flash-screen: flash does not fade out", lambda f: opacity(f, "flash-screen", "flash", 0, 0, 0, 0)),
                ("flash-screen: flash does not fade out", lambda f: opacity(f, "flash-screen", "flash", 9, 9, 9, 9, 9)),
                ("wallpaper: outgoing does not fade out", lambda f: opacity(f, "wallpaper", "outgoing", 9, 8, 10)),
                ("wallpaper: the incoming background is not visible",
                 lambda f: opacity(f, "wallpaper", "incoming", 1, 1, 1, 1, 0)),
                ("flash-screen: asked for", lambda f: f["flash-screen"].update(area=[0, 0, 1, 1])),
                ("flash-area: [0, 0, 1280, 800] is not one area",
                 lambda f: f["flash-area"].update(area=[0, 0, 1280, 800])),
                ("flash-area: drawn over [10, 20, 30, 41] at 125 ms",
                 lambda f: f["flash-area"]["samples"][1]["actors"]["flash"].update(size=[30, 41])),
                ("ripples: ring1 does not grow", lambda f: ring(f, "ring1", 10).update(scale=[0, 0])),
                ("ripples: ring3 changed by 200 ms, within its 300 ms delay",
                 lambda f: ring(f, "ring3", 3).update(scale=[1, 1])),
                ("ripples: GNOME started 0 ring1 opacity transitions", lambda f: f["ripples"]["transitions"].pop(0)),
                ("runs until 501 ms, after the last sample at 500 ms",
                 lambda f: f["flash-area"]["transitions"][0].update(duration_ms=501)),
                ("implausible timing", lambda f: f["wallpaper"]["transitions"][0].update(duration_ms=0)),
                ("missing the easing mode", lambda f: f["wallpaper"]["transitions"][0].pop("mode")),
                ("capture is malformed", lambda f: f["wallpaper"].pop("samples"))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["families"])
                self.assert_rejected(capture, message)

    def test_other_versions_and_missing_fields_are_rejected(self):
        for version in ("50.4", "52.alpha", "510"):
            with self.subTest(version=version):
                self.assert_rejected(synthetic_capture() | {"gnome_shell": version}, f"GNOME Shell {version}, expected 51")
        for field in ("gnome_shell", "monitor", "families"):
            with self.subTest(field=field):
                capture = synthetic_capture()
                del capture[field]
                self.assert_rejected(capture, f"capture is missing {field}")
        self.assert_rejected([], "capture is malformed")

    def test_a_failed_capture_a_missing_frame_and_an_unknown_image_are_rejected(self):
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "ripples"},
                             "capture failed in ripples: fake boom")
        self.assert_rejected(synthetic_capture(), "frame desktop-ripples-1350.png is missing",
                             missing="desktop-ripples-1350.png")
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")


if __name__ == "__main__":
    unittest.main()
