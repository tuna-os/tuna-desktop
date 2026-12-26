#!/usr/bin/env python3
"""Unit tests for the ext_background_effect_v1 pixel-lifetime oracle, and for
how scripts/tuna-blur-parity records it and the browser toplevel drag."""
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


# Stands in for podman: every step but the background-effect capture and the
# three toplevel drags (two browsers, and Chromium in scroll mode) succeeds.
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
    *" /bref/run-toplevel-drag.sh "*" firefox "*)
        echo "$*" >"$STUB_OUT/firefox-argv"
        echo 'stub firefox log'
        if [ -n "$STUB_FIREFOX" ]; then
            mkdir -p "$STUB_OUT/toplevel-drag-firefox"
            printf '%s' "$STUB_FIREFOX" >"$STUB_OUT/toplevel-drag-firefox/manifest.json"
        fi
        exit "$STUB_FIREFOX_EXIT" ;;
    *" /bref/run-toplevel-drag.sh "*" scroll "*)
        echo 'stub scroll log'
        if [ -n "$STUB_SCROLL" ]; then
            mkdir -p "$STUB_OUT/toplevel-drag-scroll"
            printf '%s' "$STUB_SCROLL" >"$STUB_OUT/toplevel-drag-scroll/manifest.json"
        fi
        exit "$STUB_SCROLL_EXIT" ;;
    *" /bref/run-toplevel-drag.sh "*)
        echo "$*" >"$STUB_OUT/drag-argv"
        echo 'stub drag log'
        if [ -n "$STUB_DRAG" ]; then
            mkdir -p "$STUB_OUT/toplevel-drag"
            printf '%s' "$STUB_DRAG" >"$STUB_OUT/toplevel-drag/manifest.json"
        fi
        exit "$STUB_DRAG_EXIT" ;;
esac
"""
PASSED = {"result": "passed", "blur_absent_before_commit": True,
          "blur_present_while_object_lives": True, "blur_gone_after_destroy": True}
REVISION = subprocess.run(["git", "rev-parse", "HEAD"], cwd=Path(__file__).parent, check=True,
                          stdout=subprocess.PIPE, text=True).stdout.strip()
DRAGGED = {"result": "pass", "source_revision": REVISION, "assertions": [
    "real tab detaches, follows pointer while held, and remains at drop",
    "real detached tab reattaches through underlying tab-strip DND target",
    "Escape cancels real browser detach without lost tabs or stale grab",
    "owner exit releases DND; fresh browser restarts with both fixtures and no stale attachment"]}
FIREFOXED = {"result": "pass", "source_revision": REVISION, "windows_after_escape": 2,
             "trace_counts": {"create": 0, "attach": 0, "drop": 2, "cancel": 2}, "assertions": [
                 "real tab detaches into a second window that stays mapped",
                 "real detached tab reattaches over the first window's tab strip",
                 "Escape ends the drag and pointer and keyboard work again",
                 "owner exit releases the drag and pointer and keyboard work again"]}


class LaneTests(unittest.TestCase):
    """scripts/tuna-blur-parity fails when the lifetime capture or the
    browser toplevel drag does."""

    def lane(self, exit_code, result, drag_exit=0, drag=DRAGGED, firefox_exit=0, firefox=FIREFOXED,
             scroll_exit=0, scroll=DRAGGED):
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
                     "STUB_RESULT": "" if result is None else json.dumps(result),
                     "STUB_DRAG_EXIT": str(drag_exit), "STUB_DRAG": "" if drag is None else json.dumps(drag),
                     "STUB_SCROLL_EXIT": str(scroll_exit),
                     "STUB_SCROLL": "" if scroll is None else json.dumps(scroll),
                     "STUB_FIREFOX_EXIT": str(firefox_exit),
                     "STUB_FIREFOX": "" if firefox is None else json.dumps(firefox)},
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=60, check=False)
            self.output = run.stdout.splitlines()
            self.drag_argv = (out / "drag-argv").read_text().split()
            self.assertTrue((out / "toplevel-drag-source-status.txt").exists())
            assertions = (out / "assertions.txt").read_text().splitlines()
            self.drag = [line for line in assertions if line.startswith("G-TOPLEVEL-DRAG-BROWSER ")]
            self.firefox = [line for line in assertions if line.startswith("G-TOPLEVEL-DRAG-FIREFOX ")]
            self.scroll = [line for line in assertions if line.startswith("G-TOPLEVEL-DRAG-SCROLL ")]
            self.firefox_argv = (out / "firefox-argv").read_text().split()
            return (run.returncode, self.output[-1],
                    [line for line in assertions if line not in self.drag + self.scroll + self.firefox],
                    (out / "background-effect-status.txt").read_text())

    def test_passing_capture_passes_the_lane(self):
        code, last, assertions, status = self.lane(0, PASSED)
        self.assertEqual(code, 0, last)
        self.assertIn("tuna-blur-parity: background-effect lifetime: passed", self.output)
        self.assertEqual(last, "tuna-blur-parity: browser toplevel drag: passed")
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
                # Neither gate hides the other.
                self.assertEqual(len(self.drag), 1)
                self.assertTrue(self.drag[0].startswith("G-TOPLEVEL-DRAG-BROWSER pass "), self.drag)

    def test_a_passing_browser_drag_is_recorded_once(self):
        code, _, _, _ = self.lane(0, PASSED)
        self.assertEqual(code, 0, self.output)
        self.assertEqual(len(self.drag), 1)
        self.assertTrue(self.drag[0].startswith("G-TOPLEVEL-DRAG-BROWSER pass "), self.drag)
        self.assertIn("tuna-blur-parity: browser toplevel drag: passed", self.output)
        # The proof names the checkout it ran from.
        self.assertEqual(self.drag_argv[-2:], [REVISION, "/out/toplevel-drag-source-status.txt"])

    def test_the_scroll_mode_drag_is_its_own_gate(self):
        code, _, _, _ = self.lane(0, PASSED)
        self.assertEqual(code, 0, self.output)
        self.assertEqual(len(self.scroll), 1)
        self.assertTrue(self.scroll[0].startswith("G-TOPLEVEL-DRAG-SCROLL pass "), self.scroll)

        stuck = "AssertionError('not a column where it was dropped')"
        code, last, _, _ = self.lane(
            0, PASSED, scroll_exit=1, scroll={**DRAGGED, "result": "fail", "error": stuck})
        self.assertEqual(code, 1, last)
        self.assertEqual(last, f"tuna-blur-parity: scroll-mode toplevel drag: failed (exit 1): {stuck}")
        self.assertTrue(self.scroll[0].startswith(f"G-TOPLEVEL-DRAG-SCROLL fail {stuck}"), self.scroll)
        self.assertTrue(self.drag[0].startswith("G-TOPLEVEL-DRAG-BROWSER pass "), self.drag)

    def test_a_passing_firefox_drag_records_its_trace_counts(self):
        code, _, _, _ = self.lane(0, PASSED)
        self.assertEqual(code, 0, self.output)
        self.assertEqual(len(self.firefox), 1)
        self.assertTrue(self.firefox[0].startswith("G-TOPLEVEL-DRAG-FIREFOX pass "), self.firefox)
        self.assertTrue(self.firefox[0].endswith(
            "(trace_counts create=0 attach=0 drop=2 cancel=2; windows after Escape: 2)"), self.firefox)
        self.assertIn("tuna-blur-parity: Firefox toplevel drag: passed", self.output)
        self.assertEqual(self.firefox_argv[-3:], [REVISION, "/out/toplevel-drag-source-status.txt", "firefox"])

    def test_a_failed_firefox_drag_fails_the_lane_with_its_reason(self):
        stuck = "AssertionError('timed out: 08-escaped')"
        rejected = "the browser journey's manifest does not show every step passing"
        uncounted = {key: value for key, value in FIREFOXED.items() if key != "trace_counts"}
        for name, exit_code, manifest, expected, reason in (
            ("failed", 1, {**FIREFOXED, "result": "fail", "error": stuck}, 1, stuck),
            ("skipped", 77, None, 77, "stub firefox log"),
            ("passed without a manifest", 0, None, 1, "cannot read the browser journey's manifest"),
            ("a step missing", 0, {**FIREFOXED, "assertions": FIREFOXED["assertions"][:3]}, 1, rejected),
            ("no trace counts", 0, uncounted, 1, rejected),
            ("another checkout", 0, {**FIREFOXED, "source_revision": "0" * 40}, 1, rejected),
        ):
            with self.subTest(name):
                code, last, _, _ = self.lane(0, PASSED, firefox_exit=exit_code, firefox=manifest)
                self.assertEqual(code, 1, last)
                self.assertTrue(last.startswith(
                    f"tuna-blur-parity: Firefox toplevel drag: failed (exit {expected}): {reason}"), last)
                self.assertTrue(self.firefox[0].startswith(f"G-TOPLEVEL-DRAG-FIREFOX fail {reason}"), self.firefox)
                # Neither browser hides the other.
                self.assertTrue(self.drag[0].startswith("G-TOPLEVEL-DRAG-BROWSER pass "), self.drag)

    def test_a_failed_browser_drag_fails_the_lane_with_its_reason(self):
        fallback = "AssertionError('browser fallback is not xdg_toplevel_drag acceptance')"
        rejected = "the browser journey's manifest does not show every step passing"
        for name, exit_code, manifest, expected, reason in (
            ("failed", 1, {**DRAGGED, "result": "fail", "error": fallback}, 1, fallback),
            ("cleanup", 1, {**DRAGGED, "result": "fail", "cleanup": {"errors": ["left over"]}}, 1, "left over"),
            ("skipped", 77, None, 77, "stub drag log"),
            ("timed out", 124, {**DRAGGED, "result": "fail", "assertions": []}, 124, "stub drag log"),
            ("passed without a manifest", 0, None, 1, "cannot read the browser journey's manifest"),
            ("no result", 0, {}, 1, rejected),
            ("a step missing", 0, {**DRAGGED, "assertions": DRAGGED["assertions"][:3]}, 1, rejected),
            ("another checkout", 0, {**DRAGGED, "source_revision": "0" * 40}, 1, rejected),
        ):
            with self.subTest(name):
                code, last, effect, _ = self.lane(0, PASSED, exit_code, manifest)
                self.assertEqual(code, 1, last)
                self.assertTrue(last.startswith(
                    f"tuna-blur-parity: browser toplevel drag: failed (exit {expected}): {reason}"), last)
                self.assertEqual(len(self.drag), 1)
                self.assertTrue(self.drag[0].startswith(f"G-TOPLEVEL-DRAG-BROWSER fail {reason}"), self.drag)
                self.assertEqual(len(effect), 1)
                self.assertTrue(effect[0].startswith("G-BACKGROUND-EFFECT-LIFETIME pass "), effect)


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
