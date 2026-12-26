#!/usr/bin/env python3
"""scripts/tuna-message-motion-reference on synthetic captures, and the committed reference.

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

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-message-motion-reference"
GNOME = SCRIPT.parents[1] / "tests/gnome-reference"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "MESSAGE-MOTION-REFERENCE ", "MESSAGE-MOTION-RAW "
TITLE = "GNOME 51 message list and keyboard popup"
FAMILIES = ["message-add", "message-remove", "card-expand", "card-collapse",
            "key-popup-open", "key-popup-close"]
EXPANSION = "@layout.expansion"


def synthetic_capture():
    """Made-up linear motion, with sizes and levels unlike GNOME's or Tuna Desktop's."""
    def drawn(opacity=255, height=90.0, scale=(1, 1), rise=0.0, rotation=0.0):
        return {"opacity": round(opacity), "position": [10, 20], "size": [300, height],
                "scale": list(scale), "translation": [0, rise], "rotation": rotation}

    def family(name, delays, transitions, actors):
        return {"trigger": "made up", "transitions": [
            {"actor": a, "property": p, "start_ms": 0, "duration_ms": d, "delay_ms": 0, "mode": "LINEAR"}
            for a, p, d in transitions],
            "samples": [{"t_ms": t, "png": f"message-{name}-{t:04}.png", "actors": actors(t / delays[-1])}
                        for t in delays]}

    def card(x):
        return {"card": drawn(height=70 + 70 * x), "body": drawn(height=20 + 40 * x),
                "action": drawn(height=30 * x, scale=(1, x)), "button": drawn(rotation=170 * x)}

    def popup(x):
        level = 0.9 + 0.1 * x
        return {"popup": drawn(255 * x, scale=(level, level), rise=7 * (1 - x))}

    zoom, expand, pop = [0, 25, 50, 75, 100], [0, 50, 100, 150, 200], [0, 50, 75, 100, 150]
    scales = [(a, p, 100) for a in ("item",) for p in ("scale-x", "scale-y")]
    inner = [("message", p, 100) for p in ("scale-x", "scale-y")]
    turns = [("body", EXPANSION, 200), ("action", "scale-y", 200), ("button", "rotation-angle-z", 200)]
    pops = [("popup", p, 150) for p in ("opacity", "translation-y", "scale-x", "scale-y")]
    return {
        "gnome_shell": "51.synthetic", "monitor": "1280x800",
        "families": {
            "message-add": family("message-add", zoom, scales,
                                  lambda x: {"item": drawn(height=90 * x, scale=(x, x))}),
            "message-remove": family("message-remove", zoom, scales + inner, lambda x: {
                "item": drawn(height=90 * (1 - x), scale=(1 - x, 1 - x)),
                "message": drawn(scale=(1 - x, 1 - x))}),
            "card-expand": family("card-expand", expand, turns, card),
            "card-collapse": family("card-collapse", expand, turns, lambda x: card(1 - x)),
            "key-popup-open": family("key-popup-open", pop, pops, popup),
            "key-popup-close": family("key-popup-close", pop, pops, lambda x: popup(1 - x)),
        },
    }


class MessageMotionReference(unittest.TestCase):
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
            (directory / "message-motion.json").write_text(json.dumps(capture))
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
        self.assertRegex(gnome["message_motion_js_sha256"], "^[0-9a-f]{64}$")
        self.assertEqual(list(families), FAMILIES)
        self.assertEqual(families["message-add"]["samples"][2]["item"],
                         {"opacity": 255, "scale": [0.5, 0.5], "size": [300, 45]})
        self.assertEqual(families["card-expand"]["samples"][2]["button"], {"rotation": 85})
        self.assertEqual(families["key-popup-open"]["samples"][0]["popup"],
                         {"opacity": 0, "translation": [0, 7], "scale": [0.9, 0.9], "size": [300, 90]})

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
        done, _ = self.distil(synthetic_capture(), "--publish")
        self.assertNotIn("::", done.stdout)

    def test_incomplete_or_implausible_families_are_rejected(self):
        def each(f, family, actor, field, values):
            for sample, value in zip(f[family]["samples"], values):
                sample["actors"][actor][field] = value

        def one(f, family, sample, actor, **fields):
            f[family]["samples"][sample]["actors"][actor].update(fields)

        def step(f, family, **fields):
            f[family]["transitions"][0].update(fields)

        add, remove, expand, collapse, opened, closed = FAMILIES
        for message, change in (
                ("families are", lambda f: f.pop(closed)),
                (f"{add}: fake", lambda f: f[add].update(error="fake")),
                (f"{opened}: sampled at [0, 50, 100, 150] ms", lambda f: f[opened]["samples"].pop(2)),
                (f"{add} item at 25 ms: scale is nan", lambda f: one(f, add, 1, "item", scale=[float("nan"), 1])),
                (f"{expand} button at 0 ms: rotation is None",
                 lambda f: f[expand]["samples"][0]["actors"]["button"].pop("rotation")),
                (f"{remove} message at 0 ms: not recorded",
                 lambda f: f[remove]["samples"][0]["actors"].pop("message")),
                ("opacity is outside 0 to 255", lambda f: one(f, opened, 0, "popup", opacity=300)),
                (f"{opened} popup at 0 ms: nothing is drawn", lambda f: one(f, opened, 0, "popup", size=[300, 0])),
                (f"{add}: item scale_y does not go up from 0 to 1",
                 lambda f: each(f, add, "item", "scale", [[x, 1] for x in (0, 0.2, 0.5, 0.7, 1)])),
                (f"{remove}: item scale_x does not go down from 1 to 0",
                 lambda f: each(f, remove, "item", "scale", [[1, 1]] * 5)),
                (f"{expand}: card height does not go up",
                 lambda f: each(f, expand, "card", "size", [[300, 70]] * 5)),
                (f"{collapse}: button rotation does not go down to 0",
                 lambda f: each(f, collapse, "button", "rotation", [170, 130, 90, 50, 10])),
                (f"{opened}: popup translation_y does not go down to 0",
                 lambda f: each(f, opened, "popup", "translation", [[0, 0]] * 5)),
                (f"{closed}: popup opacity only jumps",
                 lambda f: each(f, closed, "popup", "opacity", [255, 255, 0, 0, 0])),
                (f"{expand}: GNOME started 0 button rotation-angle-z transitions",
                 lambda f: f[expand]["transitions"].pop()),
                ("runs until 101 ms, after the last sample at 100 ms", lambda f: step(f, add, duration_ms=101)),
                ("implausible timing", lambda f: step(f, add, duration_ms=0)),
                ("missing the easing mode", lambda f: f[add]["transitions"][0].pop("mode")),
                ("capture is malformed", lambda f: f[add].pop("samples"))):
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
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "key-popup-open"},
                             "capture failed in key-popup-open: fake boom")
        self.assert_rejected(synthetic_capture(), "frame message-key-popup-close-0150.png is missing",
                             missing="message-key-popup-close-0150.png")
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")

    def test_the_committed_reference_is_a_whole_capture_by_the_current_script(self):
        reference = json.loads((GNOME / "message-motion-reference.json").read_text())
        self.assertEqual(list(reference["families"]), FAMILIES)
        zoom, expand, pop = [0, 25, 50, 75, 100], [0, 50, 100, 150, 200], [0, 50, 75, 100, 150]
        self.assertEqual({name: [s["t_ms"] for s in family["samples"]]
                          for name, family in reference["families"].items()},
                         dict(zip(FAMILIES, [zoom, zoom, expand, expand, pop, pop])))
        self.assertRegex(reference["gnome"]["gnome_shell"], r"^51\.")
        # A changed capture script needs a new capture.
        self.assertEqual(reference["gnome"]["message_motion_js_sha256"],
                         hashlib.sha256((GNOME / "message-motion.js").read_bytes()).hexdigest())


if __name__ == "__main__":
    unittest.main()
