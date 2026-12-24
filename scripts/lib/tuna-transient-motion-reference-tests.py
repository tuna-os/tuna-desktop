#!/usr/bin/env python3
"""scripts/tuna-transient-motion-reference on synthetic captures, and the committed reference.

The captures are made up here to exercise the distiller. They are NOT GNOME output
and must never be used as a reference.
"""
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-transient-motion-reference"
GNOME = Path(__file__).resolve().parents[2] / "tests/gnome-reference"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "TRANSIENT-MOTION-REFERENCE ", "TRANSIENT-MOTION-RAW "
TITLE = "GNOME 51 transient surfaces"
FAMILIES = ["panel-menu-open", "panel-menu-close", "osd-show", "osd-level", "osd-hide",
            "banner-in", "banner-out", "modal-open", "modal-close"]


def synthetic_capture():
    """Made-up linear motion, with durations and distances unlike GNOME's or Tuna Desktop's."""
    def family(name, step, actors, moving, duration):
        delays = [round(step * i + 0.01) for i in range(5)]
        return {
            "trigger": "made up",
            "transitions": [{"actor": actor, "property": prop, "duration_ms": duration, "delay_ms": 0, "mode": "LINEAR"}
                            for actor, props in moving.items() for prop in props],
            "samples": [{"t_ms": t, "png": f"transient-{name}-{t:04}.png", "actors": actors(min(t / duration, 1))}
                        for t in delays],
        }

    def drawn(opacity=255, scale=1, y=0, **extra):
        return {"opacity": round(opacity), "scale": [scale, scale], "pivot": [0.5, 0], "position": [10, y],
                "size": [300, 90], **extra}

    def surface(actor, rise):
        return lambda p: {actor: drawn(200 * p, 0.7 + 0.3 * p, 40 - rise * (1 - p))}

    def osd(opacity, value):
        return lambda p: {"osd": drawn(opacity(p)), "level": drawn(value=value(p))}

    def modal(opacity):
        return lambda p: {"dialog": drawn(opacity(p)), "lightbox": drawn(vignette=[0.123456789, 0.9])}

    def backwards(actors):
        return lambda p: actors(1 - p)

    menu, banner = surface("menu", 13), surface("banner", 77)
    grow = ("opacity", "scale-x", "scale-y")
    return {
        "gnome_shell": "51.synthetic", "monitor": "1280x800",
        "families": {
            "panel-menu-open": family("panel-menu-open", 37.5, menu, {"menu": (*grow, "translation-y")}, 120),
            "panel-menu-close": family("panel-menu-close", 37.5, backwards(menu), {"menu": (*grow, "translation-y")}, 120),
            "osd-show": family("osd-show", 25, osd(lambda p: 200 * p, lambda p: 0.3), {"osd": ("opacity",)}, 80),
            "osd-level": family("osd-level", 25, osd(lambda p: 200, lambda p: 0.3 + p / 3), {"level": ("value",)}, 80),
            "osd-hide": family("osd-hide", 25, osd(lambda p: 200 - 200 * p, lambda p: 0.3), {"osd": ("opacity",)}, 80),
            "banner-in": family("banner-in", 50, banner, {"banner": (*grow, "y")}, 170),
            "banner-out": family("banner-out", 50, backwards(banner), {"banner": ("opacity", "y")}, 170),
            "modal-open": family("modal-open", 25, modal(lambda p: 200 * p), {"dialog": ("opacity",)}, 80),
            "modal-close": family("modal-close", 25, modal(lambda p: 200 - 200 * p), {"dialog": ("opacity",)}, 80),
        },
    }


class TransientMotionReference(unittest.TestCase):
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
            (directory / "transient-motion.json").write_text(json.dumps(capture))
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
        self.assertRegex(gnome["transient_motion_js_sha256"], "^[0-9a-f]{64}$")
        self.assertEqual(list(families), FAMILIES)
        self.assertEqual([s["t_ms"] for s in families["panel-menu-open"]["samples"]], [0, 38, 75, 113, 150])
        self.assertEqual(families["panel-menu-open"]["samples"][0]["menu"],
                         {"opacity": 0, "scale": [0.7, 0.7], "pivot": [0.5, 0], "position": [10, 27], "size": [300, 90]})
        self.assertEqual(families["osd-level"]["transitions"], [
            {"actor": "level", "property": "value", "duration_ms": 80, "delay_ms": 0, "mode": "LINEAR"}])
        self.assertEqual(families["osd-level"]["samples"][-1]["level"]["value"], 0.63333)
        self.assertEqual(families["modal-open"]["samples"][0]["lightbox"]["vignette"], [0.12346, 0.9])

    def test_an_overshooting_curve_is_kept(self):
        """GNOME eases the banner with EASE_OUT_BACK, which passes its target."""
        capture = synthetic_capture()
        banner = [s["actors"]["banner"] for s in capture["families"]["banner-in"]["samples"]]
        banner[3].update(position=[10, 48], scale=[1.03, 1.03])
        leaving = capture["families"]["banner-out"]["samples"]
        leaving[2]["actors"]["banner"]["opacity"] = 0
        leaving[3]["actors"]["banner"]["opacity"] = 7
        done, reference = self.distil(capture)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(reference["families"]["banner-in"]["samples"][3]["banner"]["position"], [10, 48])

    def test_publish_prints_the_reference_notices_and_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            done, reference = self.distil(synthetic_capture(), "--publish", actions=True, summary=summary)
            self.assertEqual(done.returncode, 0, done.stderr)
            text = summary.read_text()
        self.assertEqual(json.loads(text.split("```json\n")[1].split("```")[0]), reference)
        self.assertEqual(json.loads(done.stdout.splitlines()[-1].removeprefix(REFERENCE)), reference)
        notices = self.notices(done)
        self.assertLessEqual(len(notices), 10, "GitHub shows at most ten notices a step")
        self.assertEqual(notices[0], (TITLE, {"gnome": reference["gnome"]}))
        self.assertEqual(notices[1:], [(f"{TITLE}: {name}", reference["families"][name]) for name in FAMILIES])
        # Outside Actions, only the log line.
        done, _ = self.distil(synthetic_capture(), "--publish")
        self.assertNotIn("::", done.stdout)
        self.assertTrue(done.stdout.splitlines()[-1].startswith(REFERENCE))

    def test_incomplete_or_implausible_families_are_rejected(self):
        def each(f, family, actor, **fields):
            """Set one value per sample for every named field."""
            for field, values in fields.items():
                for sample, value in zip(f[family]["samples"], values):
                    sample["actors"][actor][field] = value

        def one(f, family, sample, actor, **fields):
            f[family]["samples"][sample]["actors"][actor].update(fields)

        for message, change in (
                ("families are", lambda f: f.pop("osd-level")),
                ("banner-in: fake", lambda f: f["banner-in"].update(error="fake")),
                ("osd-show: sampled at [0, 25, 75, 100] ms", lambda f: f["osd-show"]["samples"].pop(2)),
                ("modal-open dialog at 25 ms: opacity is nan, not a finite number",
                 lambda f: one(f, "modal-open", 1, "dialog", opacity=float("nan"))),
                ("osd-level level at 50 ms: value is None", lambda f: one(f, "osd-level", 2, "level", value=None)),
                ("banner-in banner at 100 ms: scale is inf",
                 lambda f: one(f, "banner-in", 2, "banner", scale=[1, float("inf")])),
                ("panel-menu-open menu at 0 ms: pivot is None",
                 lambda f: f["panel-menu-open"]["samples"][0]["actors"]["menu"].pop("pivot")),
                ("modal-open lightbox at 0 ms: not recorded",
                 lambda f: f["modal-open"]["samples"][0]["actors"].pop("lightbox")),
                ("opacity is outside 0 to 255", lambda f: one(f, "osd-show", 4, "osd", opacity=300)),
                ("banner-in banner at 0 ms: nothing is drawn", lambda f: one(f, "banner-in", 0, "banner", size=[0, 90])),
                ("osd-show: osd does not fade in", lambda f: each(f, "osd-show", "osd", opacity=[9] * 5)),
                ("osd-hide: osd does not fade out", lambda f: each(f, "osd-hide", "osd", opacity=[200, 100, 90, 80, 70])),
                ("modal-close: dialog opacity only jumps",
                 lambda f: each(f, "modal-close", "dialog", opacity=[200, 200, 0, 0, 0])),
                ("panel-menu-open: menu scale does not change",
                 lambda f: each(f, "panel-menu-open", "menu", scale=[[1, 1]] * 5)),
                ("banner-out: banner position does not change",
                 lambda f: each(f, "banner-out", "banner", position=[[0, 0]] * 5)),
                ("osd-level: level value does not change", lambda f: each(f, "osd-level", "level", value=[0.5] * 5)),
                ("osd-level: osd is not shown", lambda f: each(f, "osd-level", "osd", opacity=[200, 100, 0, 0, 0])),
                ("panel-menu-close: GNOME started 0 menu opacity transitions",
                 lambda f: f["panel-menu-close"]["transitions"].pop(0)),
                ("runs until 101 ms, after the last sample at 100 ms",
                 lambda f: f["osd-hide"]["transitions"][0].update(duration_ms=101)),
                ("implausible timing", lambda f: f["modal-open"]["transitions"][0].update(duration_ms=0)),
                ("missing the easing mode", lambda f: f["modal-open"]["transitions"][0].pop("mode")),
                ("capture is malformed", lambda f: f["modal-open"].pop("samples"))):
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
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "osd-show"},
                             "capture failed in osd-show: fake boom")
        self.assert_rejected(synthetic_capture(), "frame transient-modal-close-0100.png is missing",
                             missing="transient-modal-close-0100.png")
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")

    def test_the_committed_reference_is_a_whole_capture_by_the_current_script(self):
        reference = json.loads((GNOME / "transient-motion-reference.json").read_text())
        self.assertEqual(list(reference["families"]), FAMILIES)
        self.assertEqual({name: len(family["samples"]) for name, family in reference["families"].items()},
                         dict.fromkeys(FAMILIES, 5))
        self.assertRegex(reference["gnome"]["gnome_shell"], r"^51\.")
        # A changed capture script needs a new capture.
        self.assertEqual(reference["gnome"]["transient_motion_js_sha256"],
                         hashlib.sha256((GNOME / "transient-motion.js").read_bytes()).hexdigest())


if __name__ == "__main__":
    unittest.main()
