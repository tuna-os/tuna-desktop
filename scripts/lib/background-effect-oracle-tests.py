#!/usr/bin/env python3
"""Unit tests for the ext_background_effect_v1 pixel-lifetime oracle."""
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from PIL import Image, ImageFilter

sys.path.insert(0, str(Path(__file__).resolve().parent))
import background_effect_oracle as oracle  # noqa: E402

W, H = oracle.WIDTH, oracle.HEIGHT


def sharp():
    image = Image.new("RGB", (W, H), (255, 0, 255))
    for y in range(8, H - 8):
        for x in range(8, W - 8):
            image.putpixel((x, y), (255, 255, 255) if (x // 4 + y // 4) % 2 else (0, 0, 0))
    return image


def blurred(base):
    out = base.copy()
    region = base.crop((0, 0, 288, 224)).filter(ImageFilter.GaussianBlur(6))
    out.paste(region, (0, 0))
    # Keep the subtracted hole sharp, as the client's region does.
    out.paste(base.crop((128, 96, 160, 128)), (128, 96))
    return out


def timeline(blur_at):
    base = sharp()
    on = blurred(base)
    return {name: (on if name in blur_at else base) for name, _ in oracle.LIFETIME}


ON = {"on", "remapped", "null-pending", "null-child-cached", "destroy-on",
      "destroy-pending", "destroy-child-cached"}


class LifetimeTests(unittest.TestCase):
    def test_passed_result_requires_every_lifetime_assertion(self):
        result = {
            "result": "passed",
            "blur_absent_before_commit": True,
            "blur_present_while_object_lives": True,
            "blur_gone_after_destroy": True,
        }
        self.assertTrue(oracle.verify_result(result))
        for key in ("blur_absent_before_commit", "blur_present_while_object_lives",
                    "blur_gone_after_destroy"):
            with self.subTest(key=key):
                self.assertFalse(oracle.verify_result({**result, key: False}))
        self.assertFalse(oracle.verify_result({**result, "result": "unsupported"}))

    def test_correct_lifetime_passes(self):
        crops = timeline(ON)
        self.assertTrue(oracle.verify_lifetime(crops)["blur_gone_after_destroy"])

    def test_blur_before_commit_rejected(self):
        with self.assertRaisesRegex(AssertionError, "on-pending: blur still present"):
            oracle.verify_lifetime(timeline(ON | {"on-pending"}))

    def test_blur_surviving_destroy_rejected(self):
        with self.assertRaisesRegex(AssertionError, "destroy-committed: blur still present"):
            oracle.verify_lifetime(timeline(ON | {"destroy-committed"}))

    def test_blur_never_appearing_rejected(self):
        with self.assertRaisesRegex(AssertionError, "on: blur missing"):
            oracle.verify_lifetime(timeline(ON - {"on"}))

    def test_early_removal_on_destroy_request_rejected(self):
        with self.assertRaisesRegex(AssertionError, "destroy-pending: blur missing"):
            oracle.verify_lifetime(timeline(ON - {"destroy-pending"}))


def desktop(window=None):
    """A captured output with the client window (if any) on a grey desktop."""
    image = Image.new("RGB", (W + 40, H + 30), (64, 64, 64))
    if window is not None:
        image.paste(window, ((image.width - window.width) // 2, (image.height - window.height) // 2))
    return image


class SettleTests(unittest.TestCase):
    def settle(self, frames):
        """Run the helper over frames (the last one repeats) on a fake clock."""
        self.now, self.captures = 0.0, 0

        def capture():
            frame = frames[min(self.captures, len(frames) - 1)]
            self.captures += 1
            self.now += 1  # a real capture takes time too
            return frame() if callable(frame) else frame

        def sleep(seconds):
            self.now += seconds

        return oracle.settle(capture, clock=lambda: self.now, sleep=sleep)

    def test_baseline_waits_for_the_open_animation(self):
        settled = desktop(sharp())
        for name, first in (
            ("scaled", desktop(sharp().resize((W * 9 // 10, H * 9 // 10)))),
            ("faded", Image.blend(desktop(), settled, .5)),
        ):
            with self.subTest(name):
                last = settled.copy()
                image, rect = self.settle([first, settled, last])
                self.assertIs(image, last)
                self.assertEqual(rect, (20, 15, 20 + W, 15 + H))
                self.assertEqual(self.captures, 3)

    def test_a_moving_window_is_not_settled(self):
        moved = Image.new("RGB", (W + 40, H + 30), (64, 64, 64))
        moved.paste(sharp(), (5, 5))
        _, rect = self.settle([moved, desktop(sharp())])
        self.assertEqual(rect, (20, 15, 20 + W, 15 + H))
        self.assertEqual(self.captures, 3)

    def test_changes_outside_the_window_do_not_delay_it(self):
        other = desktop(sharp())
        other.putpixel((0, 0), (1, 2, 3))
        image, _ = self.settle([desktop(sharp()), other])
        self.assertIs(image, other)

    def test_window_that_never_appears_times_out_with_the_locate_reason(self):
        with self.assertRaisesRegex(AssertionError, "did not settle.*expected one unscaled"):
            self.settle([desktop()])
        self.assertGreaterEqual(self.now, 15)

    def test_pixels_that_keep_changing_time_out(self):
        def changing():
            image = desktop(sharp())
            image.putpixel((100, 100), (self.captures % 256, 0, 0))
            return image

        with self.assertRaisesRegex(AssertionError, "pixels never settled"):
            self.settle([changing])
        self.assertGreaterEqual(self.now, 15)


# Stands in for podman: every step but the background-effect capture succeeds.
PODMAN_STUB = """#!/usr/bin/env bash
case " $* " in
    *" /bref/run-gnome.sh "*) echo 'GREF blur done' ;;
    *" /bref/run-background-effect.sh "*)
        echo 'stub capture log'
        if [ -n "$STUB_RESULT" ]; then
            mkdir -p "$STUB_OUT/background-effect"
            printf '%s' "$STUB_RESULT" >"$STUB_OUT/background-effect/result.json"
        fi
        exit "$STUB_EXIT" ;;
esac
"""
PASSED = {"result": "passed", "blur_absent_before_commit": True,
          "blur_present_while_object_lives": True, "blur_gone_after_destroy": True}


class LaneTests(unittest.TestCase):
    """scripts/tuna-blur-parity fails when the lifetime capture does."""

    def lane(self, exit_code, result):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stub, out = root / "podman", root / "out"
            compositor = root / "candidate/usr/bin/tuna-compositor"
            compositor.parent.mkdir(parents=True)
            for path, text in ((stub, PODMAN_STUB), (compositor, "")):
                path.write_text(text)
                path.chmod(0o755)
            run = subprocess.run(
                [str(Path(__file__).resolve().parents[1] / "tuna-blur-parity"),
                 "--candidate", str(root / "candidate"), "--out", str(out)],
                env={**os.environ, "PODMAN": str(stub), "STUB_OUT": str(out), "STUB_EXIT": str(exit_code),
                     "STUB_RESULT": "" if result is None else json.dumps(result)},
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60, check=False)
            return (run.returncode, run.stdout.splitlines()[-1],
                    (out / "assertions.txt").read_text().splitlines(),
                    (out / "background-effect-status.txt").read_text())

    def test_passing_capture_passes_the_lane(self):
        code, last, assertions, status = self.lane(0, PASSED)
        self.assertEqual(code, 0, last)
        self.assertEqual(last, "tuna-blur-parity: background-effect lifetime: passed")
        self.assertEqual(len(assertions), 1)
        self.assertTrue(assertions[0].startswith("G-BACKGROUND-EFFECT-LIFETIME pass "))
        self.assertEqual(status, "exit_code=0\nreason=passed\n")

    def test_failed_capture_fails_the_lane_with_its_reason(self):
        rejected = "lifetime result or required assertions did not pass"
        for name, exit_code, result, expected, reason in (
            ("failed", 1, {"result": "failed", "reason": "on: blur missing"}, 1, "on: blur missing"),
            ("unsupported", 77, {"result": "unsupported", "reason": "no blur capability"}, 77, "no blur capability"),
            ("no result", 1, None, 1, "stub capture log"),
            ("rejected", 0, {**PASSED, "blur_gone_after_destroy": False}, 1, rejected),
            ("passed without a result", 0, None, 1, "cannot read lifetime result"),
        ):
            with self.subTest(name):
                code, last, assertions, status = self.lane(exit_code, result)
                self.assertEqual(code, 1, last)
                self.assertTrue(last.startswith(
                    f"tuna-blur-parity: background-effect lifetime: failed (exit {expected}): {reason}"), last)
                self.assertEqual(len(assertions), 1)
                self.assertTrue(assertions[0].startswith(f"G-BACKGROUND-EFFECT-LIFETIME fail {reason}"), assertions)
                self.assertTrue(status.startswith(f"exit_code={expected}\nreason={reason}"), status)


# Stand in for the programs tests/blur-reference/run-background-effect.sh
# starts. The compositor stub opens the overview, for good, when the pointer
# enters its 8px hot corner, as the nested tuna-compositor does (windows.rs
# `HOT_CORNER_PX`), and starts with the pointer sprite at the centre.
HARNESS_STUBS = {
    "bin/Xvfb": "#!/bin/sh\nexec sleep 60\n",
    "bin/xdotool": """#!/bin/sh
case "$1" in
    search) echo 7 ;;
    mousemove) shift; echo "$*" >>"$OUT/moves" ;;
esac
""",
    "scripts/tuna-background-effect-client-build": "#!/bin/sh\n",
    "compositor": """#!/usr/bin/env python3
import json, os, socket, time
listener = socket.socket(socket.AF_UNIX)
listener.bind(os.path.join(os.environ["XDG_RUNTIME_DIR"], "tuna-blur"))
moves, state = os.path.join(os.environ["OUT"], "moves"), os.environ["TUNA_COMPOSITOR_STATE"]
deadline = time.monotonic() + 60
while time.monotonic() < deadline:
    path = []
    if os.path.exists(moves) and not os.environ.get("STUB_DEAF"):
        with open(moves) as lines:
            path = [[float(v) for v in line.split()[-2:]] for line in lines if line.endswith("\\n")]
    with open(state + ".new", "w") as out:
        json.dump({"windows": [], "pointer_position": path[-1] if path else [960, 600],
                   "overview_open": any(x < 8 and y < 8 for x, y in path)}, out)
    os.replace(state + ".new", state)
    time.sleep(.02)
""",
    "scripts/tuna-background-effect-proof": """#!/bin/sh
cp "$TUNA_COMPOSITOR_STATE" "$OUT/state-at-proof.json"
""",
}


class HarnessTests(unittest.TestCase):
    """run-background-effect.sh hands the proof an undisturbed desktop."""

    def harness(self, **env):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, text in HARNESS_STUBS.items():
                path = root / name
                path.parent.mkdir(exist_ok=True)
                path.write_text(text)
                path.chmod(0o755)
            out = root / "out"
            reference = Path(__file__).resolve().parents[2] / "tests/blur-reference"
            run = subprocess.run(
                [str(reference / "run-background-effect.sh")],
                env={**os.environ, "PATH": f"{root / 'bin'}:{os.environ['PATH']}", "OUT": str(out),
                     "BREF": str(reference), "SCRIPTS": str(root / "scripts"),
                     "COMPOSITOR": str(root / "compositor"),
                     "DBUS_SESSION_BUS_ADDRESS": "unix:path=/nonexistent", **env},
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60, check=False)
            state = out / "state-at-proof.json"
            return run, json.loads(state.read_text()) if state.exists() else None

    def test_pointer_neither_opens_the_overview_nor_covers_the_window(self):
        run, state = self.harness()
        self.assertEqual(run.returncode, 0, run.stdout)
        self.assertFalse(state["overview_open"], "the hot corner opened the overview")
        x, y = state["pointer_position"]
        self.assertFalse(abs(x - 960) < W and abs(y - 600) < H, f"pointer over the window at {x}, {y}")

    def test_unparked_pointer_fails_with_the_cause_last(self):
        run, state = self.harness(STUB_DEAF="1")
        self.assertNotEqual(run.returncode, 0)
        self.assertIsNone(state, "the proof ran with the pointer over the window")
        self.assertRegex(run.stdout.splitlines()[-1],
                         r"^background-effect: the pointer was not parked.*960")


if __name__ == "__main__":
    unittest.main()
