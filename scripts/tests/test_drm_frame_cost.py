#!/usr/bin/env python3
"""Unit tests of scripts/lib/drm_frame_cost.py, tuna-drm-smoke's
D-SCANOUT-COST sampler (#1045), on fake /proc trees.

They do not substitute for the run on a real compositor in the drm-smoke
lane, nor for a measurement on a physical GPU.
"""
import json
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import drm_frame_cost as cost  # noqa: E402

PID = 4242
MS = 1_000_000  # ns


def drm_fd(driver="amdgpu", device="0000:03:00.0", client="7", **engines):
    lines = ["pos:\t0", "flags:\t02100002", f"drm-driver:\t{driver}"]
    if device is not None:
        lines.append(f"drm-pdev:\t{device}")
    if client is not None:
        lines.append(f"drm-client-id:\t{client}")
    lines += [f"drm-engine-{name}:\t{value} ns" for name, value in engines.items()]
    return "\n".join(lines) + "\n"


class FrameCost(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.proc = self.root / "proc"
        self.state = self.root / "state.json"
        self.log = self.root / "client.log"
        self.write_state(None)
        self.now = 100.0

    def write_proc(self, fds, utime=100, stime=50, start=999, state="S"):
        path = self.proc / str(PID)
        (path / "fdinfo").mkdir(parents=True, exist_ok=True)
        for old in (path / "fdinfo").iterdir():
            old.unlink()
        for number, text in enumerate(fds):
            (path / "fdinfo" / str(number)).write_text(text)
        fields = [state, *["0"] * 10, str(utime), str(stime), *["0"] * 6, str(start), "0"]
        # A command name may hold spaces and parentheses.
        (path / "stat").write_text(f"{PID} (tuna) comp) {' '.join(fields)}\n")

    def write_state(self, rows):
        self.state.write_text(json.dumps({} if rows is None else {"direct_scanout": rows}))

    def sample(self, fds=(), **process):
        self.write_proc(list(fds), **process)
        return self.read()

    def read(self):
        self.now += 2.0
        return cost.take_sample(PID, self.state, proc=self.proc, clock=lambda: self.now)

    def report(self, before, after, frames=120):
        return cost.report("test", before, after, frames, tick_hz=100)

    def gpu(self, before, after, frames=100):
        return self.report(self.sample(before), self.sample(after), frames)["gpu"]

    def test_cpu_time_and_interval_per_client_frame(self):
        report = self.report(self.sample(utime=100, stime=50), self.sample(utime=130, stime=60), 80)
        self.assertEqual(report["status"], "complete")
        self.assertEqual(report["interval_s"], 2.0)
        self.assertEqual(report["cpu"], {"ms": 400.0, "tick_ms": 10.0, "ms_per_client_frame": 5.0})
        self.assertEqual(report["client_frames"], 80)

    def test_duplicate_fds_of_one_client_count_once(self):
        gpu = self.gpu([drm_fd(gfx=10 * MS)] * 3,
                       # Read one after the other: the latest reading counts.
                       [drm_fd(gfx=59 * MS), drm_fd(gfx=60 * MS), drm_fd(gfx=58 * MS)])
        self.assertEqual(gpu["status"], "available")
        self.assertEqual(gpu["busy_ms"], 50.0)
        self.assertEqual(gpu["ms_per_client_frame"], 0.5)

    def test_devices_and_engines_are_kept_apart(self):
        other = {"device": "0000:04:00.0"}  # Client ids are per device.
        gpu = self.gpu([drm_fd(gfx=0, dec=0), drm_fd(**other, gfx=5 * MS)],
                       [drm_fd(gfx=10 * MS, dec=1 * MS), drm_fd(**other, gfx=25 * MS)])
        self.assertEqual([(row["device"], row["engine"], row["busy_ms"]) for row in gpu["engines"]],
                         [("0000:03:00.0", "dec", 1.0), ("0000:03:00.0", "gfx", 10.0),
                          ("0000:04:00.0", "gfx", 20.0)])
        self.assertEqual(gpu["busy_ms"], 31.0)

    def test_two_clients_of_one_device_add_up(self):
        gpu = self.gpu([drm_fd(client="7", gfx=0), drm_fd(client="8", gfx=0)],
                       [drm_fd(client="7", gfx=3 * MS), drm_fd(client="8", gfx=4 * MS)])
        self.assertEqual([row["busy_ms"] for row in gpu["engines"]], [7.0])

    def test_capacity_is_not_engine_time(self):
        capacity = "drm-engine-capacity-video:\t2\n"
        gpu = self.gpu([drm_fd(render=0) + capacity], [drm_fd(render=MS) + capacity])
        self.assertEqual([row["engine"] for row in gpu["engines"]], ["render"])
        self.assertEqual(self.gpu([drm_fd() + capacity], [drm_fd() + capacity])["status"], "unavailable")

    def test_missing_counters_are_unavailable_never_zero(self):
        cycles = "drm-cycles-rcs:\t5\ndrm-total-cycles-rcs:\t9\n"  # xe has no time.
        for fds in ([], ["pos:\t0\n"], [drm_fd()], [drm_fd(driver="xe") + cycles]):
            with self.subTest(fds=fds):
                report = self.report(self.sample(fds), self.sample(fds))
                self.assertEqual(report["gpu"], {"status": "unavailable", "reasons": [], "engines": None,
                                                 "busy_ms": None, "ms_per_client_frame": None})
                # The CPU half stands on its own.
                self.assertEqual(report["status"], "complete")

    def test_a_measured_zero_stays_zero(self):
        gpu = self.gpu([drm_fd(gfx=5 * MS)], [drm_fd(gfx=5 * MS)])
        self.assertEqual((gpu["status"], gpu["busy_ms"], gpu["ms_per_client_frame"]), ("available", 0.0, 0.0))

    def assert_incomplete(self, before, after, reason):
        report = self.report(self.sample(before), self.sample(after))
        self.assertEqual((report["status"], report["gpu"]["status"]), ("incomplete", "incomplete"))
        self.assertIn(reason, " ".join(report["gpu"]["reasons"]))
        for key in ("engines", "busy_ms", "ms_per_client_frame"):
            self.assertIsNone(report["gpu"][key])

    def test_unusable_gpu_readings_are_incomplete(self):
        good = [drm_fd(gfx=5 * MS)]
        self.assert_incomplete(good, [drm_fd(gfx=4 * MS)], "went backwards")
        self.assert_incomplete(good, [], "disappeared")
        self.assert_incomplete(good, [drm_fd(client="8", gfx=9 * MS)], "disappeared")
        self.assert_incomplete(good, [*good, drm_fd(client="8", gfx=9 * MS)], "appeared")
        self.assert_incomplete(good, [drm_fd()], "engines changed")
        self.assert_incomplete(good, [drm_fd(client=None, gfx=9 * MS)], "client id")
        self.assert_incomplete(good, [drm_fd(gfx="many")], "malformed")
        blind = drm_fd(driver="other", device=None)
        self.assert_incomplete([*good, blind], [*good, blind], "no engine counters")

    def test_a_reused_or_dead_pid_is_an_error(self):
        first = self.sample()
        with self.assertRaisesRegex(cost.SampleError, "another process"):
            self.report(first, self.sample(start=1000))
        with self.assertRaisesRegex(cost.SampleError, "exited"):
            self.sample(state="Z")
        (self.proc / str(PID) / "stat").unlink()
        with self.assertRaisesRegex(cost.SampleError, "exited"):
            self.read()

    def test_cpu_time_going_backwards_is_an_error(self):
        with self.assertRaisesRegex(cost.SampleError, "backwards"):
            self.report(self.sample(utime=100), self.sample(utime=90))

    def test_no_client_frames_is_an_error(self):
        first = self.sample()
        for frames in (0, -30):
            with self.assertRaisesRegex(cost.SampleError, "client frames"):
                self.report(first, self.sample(), frames)

    def scanout(self, before, after, frames=120):
        self.write_state(before)
        first = self.sample([drm_fd(gfx=0)])
        self.write_state(after)
        return self.report(first, self.sample([drm_fd(gfx=MS)], utime=110), frames)

    @staticmethod
    def output(in_use, frames, name="DP-1", fallback=None):
        return {"output": name, "in_use": in_use, "frames": frames, "fallback": fallback}

    def test_direct_frames(self):
        report = self.scanout([self.output(True, 60)], [self.output(True, 179)])
        self.assertEqual(report["scanout"], {"mode": "direct", "enabled": True, "direct_frames": 119,
                                             "fallback": []})
        self.assertEqual(report["status"], "complete")
        # A second, idle output does not matter.
        idle = self.output(False, 0, "HDMI-1", "NotFullscreen")
        report = self.scanout([self.output(True, 0), idle], [self.output(True, 120), idle])
        self.assertEqual(report["scanout"]["mode"], "direct")

    def test_composited_frames(self):
        report = self.scanout(None, None)
        self.assertEqual(report["scanout"], {"mode": "composited", "enabled": False, "direct_frames": 0,
                                             "fallback": []})
        # The flag is on but the kernel refuses the buffer: a result to keep.
        refused = [self.output(False, 0, fallback="Refused")]
        report = self.scanout(refused, refused)
        self.assertEqual((report["scanout"]["mode"], report["scanout"]["fallback"], report["status"]),
                         ("composited", ["Refused"], "complete"))

    def test_mixed_frames_give_no_cost_per_frame(self):
        for before, after in (
                ([self.output(True, 60)], [self.output(False, 100)]),
                ([self.output(False, 60)], [self.output(True, 100)]),
                # In use at both ends, composited for a while in between.
                ([self.output(True, 60)], [self.output(True, 120)]),
                ([self.output(False, 60)], [self.output(False, 80)]),
                (None, [self.output(True, 100)])):
            with self.subTest(before=before, after=after):
                report = self.scanout(before, after)
                self.assertEqual((report["scanout"]["mode"], report["status"]), ("mixed", "incomplete"))
                self.assertIsNone(report["cpu"]["ms_per_client_frame"])
                self.assertIsNone(report["gpu"]["ms_per_client_frame"])
                self.assertTrue(all(row["ms_per_client_frame"] is None for row in report["gpu"]["engines"]))

    def test_a_reset_direct_frame_count_is_an_error(self):
        with self.assertRaisesRegex(cost.SampleError, "backwards"):
            self.scanout([self.output(True, 60)], [self.output(True, 10)])

    def test_an_unreadable_state_file_is_an_error(self):
        self.write_proc([])
        for text in ("", "[]"):
            self.state.write_text(text)
            with self.assertRaisesRegex(cost.SampleError, "state"):
                self.read()
        self.state.unlink()
        with self.assertRaisesRegex(cost.SampleError, "state"):
            self.read()

    def test_only_whole_frame_lines_count(self):
        self.assertIsNone(cost.last_frames(self.log))
        self.log.write_text("DMABUF 3\nPITCH 4352\n")
        self.assertIsNone(cost.last_frames(self.log))
        self.log.write_text("PITCH 4352\nFRAMES 30\nFRAMES 60\nFRAMES 9")
        self.assertEqual(cost.last_frames(self.log), 60)

    def run_client(self, stop_at=None, fps=60):
        """measure() against a fake clock and a client drawing at `fps`."""
        clock = [10.0]

        def frames():
            drawn = int(clock[0] * fps)
            return drawn if stop_at is None else min(drawn, stop_at)

        def sleep(seconds):
            clock[0] += seconds
            self.log.write_text("".join(f"FRAMES {n}\n" for n in range(30, frames() + 1, 30)))
            self.write_proc([], utime=frames())

        sleep(0.1)
        return cost.measure(PID, 5, self.state, self.log, "run", proc=self.proc,
                            clock=lambda: clock[0], sleep=sleep, tick_hz=100)

    def test_the_interval_runs_between_two_frame_reports(self):
        report = self.run_client()
        self.assertGreaterEqual(report["interval_s"], 5)
        self.assertLess(report["interval_s"], 5.6)
        self.assertEqual(report["client_frames"] % 30, 0)
        # Whole reports, so the rate is right to within a poll at each end.
        self.assertAlmostEqual(report["client_frames"] / report["interval_s"], 60, delta=0.5)
        self.assertEqual(report["cpu"]["ms_per_client_frame"], 10.0)
        self.assertLess(max(report["boundary_ms"]), 10)

    def test_a_client_that_stops_is_an_error(self):
        for stop_at in (605, 700):  # Before the first report, and between.
            with self.subTest(stop_at=stop_at), self.assertRaisesRegex(cost.SampleError, "no new FRAMES"):
                self.run_client(stop_at=stop_at)


if __name__ == "__main__":
    unittest.main()
