#!/usr/bin/env python3
"""Unit tests for runa/gpu: what it reads from the log of the shell's frames, and what it reports."""
import importlib.machinery
import importlib.util
import sys
import unittest
from unittest import mock
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).resolve().parents[2] / "runa/gpu"
loader = importlib.machinery.SourceFileLoader("runa_gpu", str(SCRIPT))
spec = importlib.util.spec_from_loader("runa_gpu", loader)
gpu = importlib.util.module_from_spec(spec)
loader.exec_module(gpu)


def made(surface, name):
    return (f'[   1.000] {{Default Queue}}  -> zwlr_layer_shell_v1#9.get_layer_surface(new id zwlr_layer_surface_v1#8, '
            f'wl_surface#{surface}, nil, 2, "{name}")')


def drawn(surface, at):
    return (f"[{at:8.3f}] {{Default Queue}}  -> wl_surface#{surface}.attach(wl_buffer#4, 0, 0)\n"
            f"[{at:8.3f}] {{Default Queue}}  -> wl_surface#{surface}.commit()")


class Frames(unittest.TestCase):
    def test_only_the_bars_frames_count(self):
        log = "\n".join([made(20, "tuna-panel"), made(30, "tuna-shell-dash"), drawn(20, 100), drawn(30, 105),
                         "[ 110.000] {Default Queue}  -> wl_surface#20.commit()", drawn(20, 116.5),
                         # The number is used again, for another surface.
                         made(20, "tuna-shell-overview"), drawn(20, 130)])
        self.assertEqual(gpu.bar_frames(log), [100, 116.5])

    def test_a_bar_that_stands_still_is_told(self):
        # Two openings, of which one stands still for 300 ms, each with a closing.
        opening = [1010, 1026, 1326, 1342], [5010, 5030, 5050]
        closing = [3010, 3027], [7010, 7027]
        found = gpu.presses([1000, 3000, 5000, 7000], [t for ts in (*opening, *closing) for t in ts])
        self.assertEqual(found["opening"], {"frames": 3.5, "pause": 160, "worst": 300})
        self.assertEqual(found["closing"], {"frames": 2, "pause": 17, "worst": 17})

    def test_the_late_frames_leave_that_pause_out(self):
        log = "\n".join(drawn(20, at) for at in (1010, 1026, 1326, 1342))
        self.assertEqual([round(gap) for gap in gpu.between(log)], [16, 16])

    def test_a_bar_that_never_moves_is_the_worst(self):
        found = gpu.presses([1000, 3000], [3010, 3027])
        self.assertEqual(found["opening"], {"frames": 0, "pause": gpu.MOTION, "worst": gpu.MOTION})


    def test_waits_for_the_compositor_are_added_up(self):
        def wait(at, took, callback):
            return (f"[{at:8.3f}] {{Default Queue}}  -> wl_display#1.sync(new id wl_callback#{callback})\n"
                    f"[{at + took:8.3f}] {{Default Queue}} wl_callback#{callback}.done(0)")
        # A frame callback is no such wait, nor is what comes with the closing.
        log = "\n".join([wait(1010, 16, 40), "[1030.000] {Default Queue} wl_callback#50.done(99)", wait(1040, 20, 40),
                         wait(3010, 5, 40), wait(5010, 14, 40), wait(5030, 14, 41)])
        self.assertEqual(gpu.round_trips([1000, 3000, 5000, 7000], log), {"count": 2, "each": 15, "together": 32})


class Report(unittest.TestCase):
    def result(self, shell, **more):
        way = {"frames": 11.5, "pause": 17.0, "worst": 20.0}
        spent = {"shell_cpu": 0.5, "shell_gpu": 0.04, "compositor_cpu": 1.0, "compositor_gpu": None}
        return {"shell": shell, "scale": 1.0, "ready": 0.9, "shell_mib": 100.0, "compositor_mib": 50.0,
                "shell_driver": "radv", "idle": spent, "overview": spent,
                "frames": {"count": 200, "median": 16.7, "p95": 20.0, "late": 1.0, "slots": [], "asked_after": None,
                           "drawn_after": None, "round_trips": None, "opening": way, "closing": way}, **more}

    def test_gnome_is_compared_with_shell_and_compositor(self):
        gnome = self.result("gnome", version="51.0", shell_mib=240.0)
        del gnome["compositor_mib"]
        gnome["frames"] = {"opening": {"frames": 17.0}, "closing": {"frames": 16.5}}
        for when in ("idle", "overview"):
            gnome[when] = {"shell_cpu": 2.0, "shell_gpu": 0.2}
        said = gpu.table([("Radeon", "radv", True)], [self.result("runa"), self.result("runa", scale=2.0), gnome])
        self.assertIn("Against GNOME Shell 51.0", said)
        self.assertIn("| runa | 1.50 / 0.04 | 1.50 / 0.04 | 150 MiB |\n| gnome | 2.00 / 0.20 | 2.00 / 0.20 | 240 MiB |", said)
        self.assertIn("| gnome | 1.0 | 17 | – | – | 16.5 | – | – |", said)
        self.assertIn("| 2.0 / 0.2 | – / – |", said)

    def gnome_with_motion(self, **more):
        gnome = self.result("gnome", version="51.0", **more)
        gnome["frames"] = {"opening": {"frames": 17.0}, "closing": {"frames": 16.5}}
        return gnome

    def test_reduced_motion_is_reported_beside_the_default(self):
        gnome = self.gnome_with_motion(reduced_motion="measured",
                                       frames_reduced_motion={"opening": {"frames": 9.0}, "closing": {"frames": 8.5}})
        said = gpu.table([("Radeon", "radv", True)], [self.result("runa"), gnome])
        self.assertIn("Reduced Motion on GNOME Shell 51.0 (report only)", said)
        self.assertIn("| 51.0 | default | 17 | 16.5 |\n| 51.0 | reduce | 9 | 8.5 |", said)

    def test_reduced_motion_that_is_unmeasured_says_why(self):
        for why in ("unmeasured: key absent in GNOME 51.0",
                    "unmeasured: GNOME Shell renders in software, which turns its animations off"):
            said = gpu.table([], [self.result("runa"), self.gnome_with_motion(reduced_motion=why)])
            self.assertIn(f"- {why}", said)
            self.assertNotIn("| reduce |", said)

    def test_a_report_without_the_reduced_motion_pass_has_no_such_lines(self):
        self.assertNotIn("Reduced Motion", gpu.table([], [self.result("runa"), self.gnome_with_motion()]))

    def test_without_gnome_there_is_no_comparison_with_it(self):
        self.assertNotIn("Against GNOME", gpu.table([], [self.result("gtk"), self.result("runa")]))


class FakeGnome:
    """Stands in for `Gnome`: answers the scripts that `reduced_motion` sends, and presses Super at a set time."""

    version = "51.0"

    def __init__(self, key=True, taken="reduce", animations=True, painted=(), broken=None):
        self.key, self.taken, self.animations, self.painted, self.broken = key, taken, animations, painted, broken
        self.scripts, self.presses = [], 0

    def run(self, script):
        self.scripts.append(script)
        if self.broken and script == self.broken:
            raise RuntimeError("GNOME Shell: gone")
        if script == gpu.HAS_REDUCED_MOTION:
            return self.key
        if script == gpu.SET_REDUCED_MOTION:
            return self.taken
        if script.endswith("enable_animations"):
            return self.animations
        if script == "painted":
            return list(self.painted)
        return 1

    def super(self):
        self.presses += 1

    def closed(self):
        pass


class ReducedMotion(unittest.TestCase):
    def setUp(self):
        patched = mock.patch.object(gpu.time, "sleep")
        patched.start()
        self.addCleanup(patched.stop)
        # Press k happens at 1000 * k ms; a painted frame is in microseconds.
        clock = iter(range(0, 100))
        patched = mock.patch.object(gpu.time, "time", lambda: next(clock))
        patched.start()
        self.addCleanup(patched.stop)

    def frames(self):
        # Three frames after each press that opens, one after each that closes.
        return [1000 * k * 1000 + 10_000 for k in range(2 * gpu.ROUNDS) for _ in range(3 if k % 2 == 0 else 1)]

    def test_frames_are_counted_per_opening_and_closing_and_the_key_is_reset(self):
        gnome, result = FakeGnome(painted=self.frames()), {"shell_driver": "radv, /dev/dri/renderD128"}
        gpu.reduced_motion(gnome, result, software=False)
        self.assertEqual(result["reduced_motion"], "measured")
        self.assertEqual(result["frames_reduced_motion"], {"opening": {"frames": 3}, "closing": {"frames": 1}})
        self.assertEqual(gnome.presses, 2 * gpu.ROUNDS)
        self.assertIn("'reduce'", gnome.scripts[gnome.scripts.index(gpu.SET_REDUCED_MOTION)])
        self.assertEqual(gnome.scripts[-1], gpu.RESET_REDUCED_MOTION)

    def test_a_schema_without_the_key_is_unmeasured(self):
        gnome, result = FakeGnome(key=False), {"shell_driver": "radv, /dev/dri/renderD128"}
        gpu.reduced_motion(gnome, result, software=False)
        self.assertEqual(result, {"shell_driver": "radv, /dev/dri/renderD128",
                                  "reduced_motion": "unmeasured: key absent in GNOME 51.0"})
        self.assertEqual(gnome.presses, 0)
        self.assertNotIn(gpu.SET_REDUCED_MOTION, gnome.scripts)

    def test_software_rendering_is_unmeasured_and_touches_nothing(self):
        for software, driver in ((True, "radv, /dev/dri/renderD128"), (False, "software"), (False, "lavapipe")):
            gnome, result = FakeGnome(), {"shell_driver": driver}
            gpu.reduced_motion(gnome, result, software)
            self.assertTrue(result["reduced_motion"].startswith("unmeasured: GNOME Shell renders in software"), driver)
            self.assertNotIn("frames_reduced_motion", result)
            self.assertEqual((gnome.scripts, gnome.presses), ([], 0))

    def test_it_never_raises_and_still_resets_the_key(self):
        gnome, result = FakeGnome(broken="painted"), {"shell_driver": "radv, /dev/dri/renderD128"}
        gpu.reduced_motion(gnome, result, software=False)
        self.assertTrue(result["reduced_motion"].startswith("unmeasured: RuntimeError"))
        self.assertNotIn("frames_reduced_motion", result)
        self.assertEqual(gnome.scripts[-1], gpu.RESET_REDUCED_MOTION)

    def test_animations_off_or_a_write_that_did_not_take_is_unmeasured(self):
        for gnome in (FakeGnome(animations=False), FakeGnome(taken="no-preference")):
            result = {"shell_driver": "radv, /dev/dri/renderD128"}
            gpu.reduced_motion(gnome, result, software=False)
            self.assertTrue(result["reduced_motion"].startswith("unmeasured:"))
            self.assertEqual(gnome.presses, 0)
            self.assertEqual(gnome.scripts[-1], gpu.RESET_REDUCED_MOTION)


if __name__ == "__main__":
    unittest.main()
