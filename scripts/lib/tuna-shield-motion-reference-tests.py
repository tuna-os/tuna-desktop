#!/usr/bin/env python3
"""scripts/tuna-shield-motion-reference on synthetic captures.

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

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-shield-motion-reference"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "SHIELD-MOTION-REFERENCE ", "SHIELD-MOTION-RAW "
TITLE = "GNOME 51 lock curtain and screen transition"
FAMILIES = ["screen-transition", "curtain-lower", "curtain-lift"]


def synthetic_capture():
    """Made-up linear motion, with durations unlike GNOME's or Tuna Desktop's."""
    def family(name, delays, actor, prop, drawn, duration, delay=0):
        return {
            "trigger": "made up",
            "transitions": [{"actor": actor, "property": prop, "duration_ms": duration, "delay_ms": delay,
                             "mode": "LINEAR"}],
            "samples": [{"t_ms": t, "png": f"shield-{name}-{t:04}.png",
                         "actors": {actor: drawn(min(max(t - delay, 0) / duration, 1))}} for t in delays],
        }

    def drawn(opacity=255, y=0):
        return {"opacity": round(opacity), "translation": [0, y], "position": [0, y], "size": [1280, 800],
                "scale": [1, 1]}

    return {
        "gnome_shell": "51.synthetic", "monitor": "1280x800",
        "families": {
            "screen-transition": family("screen-transition", [0, 250, 375, 500, 625, 750], "screen", "opacity",
                                        lambda p: drawn(opacity=255 * (1 - p)), 410, 270),
            "curtain-lower": family("curtain-lower", [0, 62, 125, 187, 250], "curtain", "translation-y",
                                    lambda p: drawn(y=-800 * (1 - p)), 210),
            "curtain-lift": family("curtain-lift", [0, 62, 125, 187, 250, 300], "curtain", "translation-y",
                                   lambda p: drawn(y=-800 * p), 190),
        },
    }


class ShieldMotionReference(unittest.TestCase):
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
            (directory / "shield-motion.json").write_text(json.dumps(capture))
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
        self.assertRegex(gnome["shield_motion_js_sha256"], "^[0-9a-f]{64}$")
        self.assertEqual(list(families), FAMILIES)
        self.assertEqual(families["screen-transition"]["transitions"], [
            {"actor": "screen", "property": "opacity", "duration_ms": 410, "delay_ms": 270, "mode": "LINEAR"}])
        self.assertEqual([s["t_ms"] for s in families["curtain-lift"]["samples"]], [0, 62, 125, 187, 250, 300])
        self.assertEqual(families["curtain-lower"]["samples"][0]["curtain"], {
            "opacity": 255, "translation": [0, -800], "position": [0, -800], "size": [1280, 800], "scale": [1, 1]})
        self.assertEqual(families["curtain-lift"]["samples"][1]["curtain"]["translation"], [0, -261.05263])

    def test_the_lift_may_take_any_time_its_samples_cover(self):
        for duration in (120, 250, 300):
            with self.subTest(duration=duration):
                capture = synthetic_capture()
                capture["families"]["curtain-lift"]["transitions"][0]["duration_ms"] = duration
                done, reference = self.distil(capture)
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertEqual(reference["families"]["curtain-lift"]["transitions"][0]["duration_ms"], duration)

    def test_publish_prints_the_reference_notices_and_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            done, reference = self.distil(synthetic_capture(), "--publish", actions=True, summary=summary)
            self.assertEqual(done.returncode, 0, done.stderr)
            text = summary.read_text()
        self.assertEqual(json.loads(text.split("```json\n")[1].split("```")[0]), reference)
        self.assertEqual(json.loads(done.stdout.splitlines()[-1].removeprefix(REFERENCE)), reference)
        self.assertEqual(self.notices(done), [(TITLE, reference)])
        # Outside Actions, only the log line.
        done, _ = self.distil(synthetic_capture(), "--publish")
        self.assertNotIn("::", done.stdout)
        self.assertTrue(done.stdout.splitlines()[-1].startswith(REFERENCE))

    def test_a_reference_too_long_for_one_notice_is_split(self):
        capture = synthetic_capture()
        capture["families"]["curtain-lift"]["trigger"] = "%" * 1000
        done, reference = self.distil(capture, "--publish", actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.notices(done), [
            (TITLE, {"gnome": reference["gnome"]}),
            *((f"{TITLE}: {name}", reference["families"][name]) for name in FAMILIES)])

    def test_incomplete_or_implausible_families_are_rejected(self):
        def each(f, family, actor, field, values):
            for sample, value in zip(f[family]["samples"], values):
                sample["actors"][actor][field] = value

        def one(f, family, sample, actor, **fields):
            f[family]["samples"][sample]["actors"][actor].update(fields)

        def heights(*values):
            return [[0, y] for y in values]

        for message, change in (
                ("families are", lambda f: f.pop("curtain-lift")),
                ("curtain-lower: fake", lambda f: f["curtain-lower"].update(error="fake")),
                ("curtain-lower: sampled at [0, 62, 187, 250] ms", lambda f: f["curtain-lower"]["samples"].pop(2)),
                ("screen-transition screen at 250 ms: opacity is nan, not a finite number",
                 lambda f: one(f, "screen-transition", 1, "screen", opacity=float("nan"))),
                ("curtain-lift curtain at 125 ms: translation is inf",
                 lambda f: one(f, "curtain-lift", 2, "curtain", translation=[0, float("inf")])),
                ("curtain-lift curtain at 0 ms: size is None",
                 lambda f: f["curtain-lift"]["samples"][0]["actors"]["curtain"].pop("size")),
                ("curtain-lift curtain at 0 ms: not recorded",
                 lambda f: f["curtain-lift"]["samples"][0]["actors"].pop("curtain")),
                ("opacity is outside 0 to 255", lambda f: one(f, "screen-transition", 0, "screen", opacity=300)),
                ("curtain-lower curtain at 0 ms: nothing is drawn",
                 lambda f: one(f, "curtain-lower", 0, "curtain", size=[1280, 0])),
                ("curtain-lower: curtain translation-y does not end at 0",
                 lambda f: each(f, "curtain-lower", "curtain", "translation", heights(-800, -600, -400, -200, -9))),
                ("curtain-lift: curtain translation-y does not start at 0",
                 lambda f: each(f, "curtain-lift", "curtain", "translation", heights(-9, -99, -200, -400, -800, -800))),
                ("curtain-lift: curtain translation-y does not change",
                 lambda f: each(f, "curtain-lift", "curtain", "translation", heights(*[0] * 6))),
                ("curtain-lift: curtain translation-y only jumps",
                 lambda f: each(f, "curtain-lift", "curtain", "translation", heights(0, 0, 0, -800, -800, -800))),
                ("screen-transition: screen opacity does not end at 0",
                 lambda f: each(f, "screen-transition", "screen", "opacity", [255, 255, 200, 100, 50, 7])),
                ("curtain-lift: GNOME started 0 curtain translation-y transitions",
                 lambda f: f["curtain-lift"]["transitions"].pop()),
                ("curtain-lift: GNOME started 2 curtain translation-y transitions",
                 lambda f: f["curtain-lift"]["transitions"].append(f["curtain-lift"]["transitions"][0])),
                ("runs until 751 ms, after the last sample at 750 ms",
                 lambda f: f["screen-transition"]["transitions"][0].update(duration_ms=481)),
                ("implausible timing", lambda f: f["curtain-lower"]["transitions"][0].update(duration_ms=0)),
                ("missing the easing mode", lambda f: f["curtain-lower"]["transitions"][0].pop("mode")),
                ("capture is malformed", lambda f: f["curtain-lower"].pop("samples"))):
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
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "curtain-lift"},
                             "capture failed in curtain-lift: fake boom")
        self.assert_rejected(synthetic_capture(), "frame shield-curtain-lift-0300.png is missing",
                             missing="shield-curtain-lift-0300.png")
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")


if __name__ == "__main__":
    unittest.main()
