#!/usr/bin/env python3
"""scripts/tuna-popup-motion-reference on synthetic captures, and the committed reference.

The captures are made up here to exercise the distiller. They are NOT GNOME output
and must never be used as a reference. tests/gnome-reference/popup-motion-reference.json
is what the distiller kept of a real GNOME 51 capture; it must be whole and made by
the current popup-motion.js.
"""
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-popup-motion-reference"
GNOME = Path(__file__).resolve().parents[2] / "tests/gnome-reference"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "POPUP-MOTION-REFERENCE ", "POPUP-MOTION-RAW "
TITLE = "GNOME 51 popup surfaces"
FAMILIES = ["quick-submenu-open", "quick-submenu-close", "switcher-thumbnails-in", "switcher-popup-out"]
DIM = "@effects.dim.brightness"


def synthetic_capture():
    """Made-up linear motion, with sizes and levels unlike GNOME's or Tuna Desktop's."""
    def drawn(opacity=255, height=90, **extra):
        return {"opacity": round(opacity), "position": [10, 20], "size": [300, round(height)], **extra}

    def transition(actor, prop, start, duration):
        return {"actor": actor, "property": prop, "start_ms": start, "duration_ms": duration,
                "delay_ms": 0, "mode": "LINEAR"}

    def family(name, delays, transitions, actors):
        return {"trigger": "made up", "transitions": transitions, "samples": [
            {"t_ms": t, "png": f"popup-{name}-{t:04}.png", "actors": actors(t)} for t in delays]}

    def first(t):
        return min(t / 200, 1)

    def second(t):
        return max(t - 200, 0) / 200

    long = [0, 50, 100, 150, 200, 250, 300, 350, 400]
    short = [0, 25, 50, 75, 100]
    return {
        "gnome_shell": "51.synthetic", "monitor": "1280x800",
        "families": {
            "quick-submenu-open": family("quick-submenu-open", long, [
                transition("submenu", "height", 0, 200), transition("content", "opacity", 200, 200),
                transition("menu", DIM, 0, 400)], lambda t: {
                    "submenu": drawn(height=111 * first(t)), "content": drawn(255 * second(t)),
                    "menu": drawn(dim=120 - t / 10)}),
            "quick-submenu-close": family("quick-submenu-close", long, [
                transition("submenu", "height", 200, 200), transition("content", "opacity", 0, 200),
                transition("menu", DIM, 0, 400)], lambda t: {
                    "submenu": drawn(height=111 * (1 - second(t))), "content": drawn(255 * (1 - first(t))),
                    "menu": drawn(dim=80 + t / 10)}),
            "switcher-thumbnails-in": family("switcher-thumbnails-in", short, [
                transition("thumbnails", "opacity", 0, 90)], lambda t: {
                    "popup": drawn(), "thumbnails": drawn(255 * min(t / 90, 1))}),
            "switcher-popup-out": family("switcher-popup-out", short, [
                transition("popup", "opacity", 0, 90)], lambda t: {"popup": drawn(255 * (1 - min(t / 90, 1)))}),
        },
    }


class PopupMotionReference(unittest.TestCase):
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
            (directory / "popup-motion.json").write_text(json.dumps(capture))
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
        self.assertRegex(gnome["popup_motion_js_sha256"], "^[0-9a-f]{64}$")
        self.assertEqual(list(families), FAMILIES)
        opened = families["quick-submenu-open"]
        self.assertEqual(opened["samples"][0]["menu"],
                         {"opacity": 255, "position": [10, 20], "size": [300, 90], "dim": 120.0})
        self.assertEqual(opened["samples"][0]["submenu"]["size"], [300, 0])
        self.assertEqual([t["start_ms"] for t in opened["transitions"]], [0, 200, 0])

    def test_a_closed_submenu_may_leave_its_content_no_height(self):
        """The box inside a submenu of height 0 can be allocated none either."""
        capture = synthetic_capture()
        capture["families"]["quick-submenu-open"]["samples"][0]["actors"]["content"]["size"] = [300, 0]
        done, _ = self.distil(capture)
        self.assertEqual(done.returncode, 0, done.stderr)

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

        def step(f, family, index, **fields):
            f[family]["transitions"][index].update(fields)

        opened, closed = "quick-submenu-open", "quick-submenu-close"
        strip, out = "switcher-thumbnails-in", "switcher-popup-out"
        for message, change in (
                ("families are", lambda f: f.pop(out)),
                (f"{strip}: fake", lambda f: f[strip].update(error="fake")),
                (f"{out}: sampled at [0, 25, 75, 100] ms", lambda f: f[out]["samples"].pop(2)),
                (f"{opened} menu at 50 ms: dim is nan, not a finite number",
                 lambda f: one(f, opened, 1, "menu", dim=float("nan"))),
                (f"{opened} menu at 0 ms: dim is None", lambda f: f[opened]["samples"][0]["actors"]["menu"].pop("dim")),
                (f"{strip} thumbnails at 0 ms: not recorded",
                 lambda f: f[strip]["samples"][0]["actors"].pop("thumbnails")),
                ("opacity is outside 0 to 255", lambda f: one(f, out, 0, "popup", opacity=300)),
                ("dim is outside 0 to 255", lambda f: one(f, opened, 0, "menu", dim=-1)),
                (f"{out} popup at 0 ms: nothing is drawn", lambda f: one(f, out, 0, "popup", size=[300, 0])),
                (f"{opened}: submenu height does not go up from 0",
                 lambda f: each(f, opened, "submenu", "size", [[300, 5]] * 9)),
                (f"{closed}: content opacity does not go down to 0",
                 lambda f: each(f, closed, "content", "opacity", [255] * 9)),
                (f"{opened}: menu dim does not go down", lambda f: each(f, opened, "menu", "dim", [127] * 9)),
                (f"{strip}: thumbnails opacity only jumps",
                 lambda f: each(f, strip, "thumbnails", "opacity", [0, 0, 255, 255, 255])),
                (f"{strip}: popup is not shown", lambda f: each(f, strip, "popup", "opacity", [255, 0, 0, 0, 0])),
                (f"{out}: GNOME started 0 popup opacity transitions", lambda f: f[out]["transitions"].pop()),
                (f"{opened}: content opacity starts at 0 ms, not when submenu height ends at 200 ms",
                 lambda f: step(f, opened, 1, start_ms=0)),
                ("runs until 101 ms, after the last sample at 100 ms", lambda f: step(f, out, 0, duration_ms=101)),
                ("implausible timing", lambda f: step(f, out, 0, duration_ms=0)),
                ("missing the easing mode", lambda f: f[out]["transitions"][0].pop("mode")),
                ("capture is malformed", lambda f: f[out].pop("samples"))):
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
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "switcher-popup-out"},
                             "capture failed in switcher-popup-out: fake boom")
        self.assert_rejected(synthetic_capture(), "frame popup-switcher-popup-out-0100.png is missing",
                             missing="popup-switcher-popup-out-0100.png")
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")

    def test_the_committed_reference_is_a_whole_capture_by_the_current_script(self):
        reference = json.loads((GNOME / "popup-motion-reference.json").read_text())
        self.assertEqual(list(reference["families"]), FAMILIES)
        long, short = [0, 50, 100, 150, 200, 250, 300, 350, 400], [0, 25, 50, 75, 100]
        self.assertEqual({name: [s["t_ms"] for s in family["samples"]]
                          for name, family in reference["families"].items()},
                         dict(zip(FAMILIES, [long, long, short, short])))
        self.assertRegex(reference["gnome"]["gnome_shell"], r"^51\.")
        # A changed capture script needs a new capture.
        self.assertEqual(reference["gnome"]["popup_motion_js_sha256"],
                         hashlib.sha256((GNOME / "popup-motion.js").read_bytes()).hexdigest())


if __name__ == "__main__":
    unittest.main()
