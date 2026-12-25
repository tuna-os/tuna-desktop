#!/usr/bin/env python3
"""Unit tests of scripts/lib/drm_frame_cost.py, tuna-drm-smoke's
D-SCANOUT-COST sampler (#1045), on fake /proc trees.

They do not substitute for the run on a real compositor in the drm-smoke
lane, nor for a measurement on a physical GPU.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import unittest.mock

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

MOUSE = {"name": "Tuna D-POINTER Mouse"}


class CursorCost(unittest.TestCase):
    """The pointer-motion mode (D-CURSOR-COST): no client, the sampler moves
    the pointer itself. The fake mouse plays the compositor's part."""

    setUp = FrameCost.setUp
    write_state = FrameCost.write_state
    write_proc = FrameCost.write_proc

    def run_motion(self, plane=True, drawn=True, lose=0, flip_after=None, frames=None,
                   fds=(), locked_at=None, devices_after_add=True):
        test = self
        clock = [10.0]
        moves = []
        world = {"received": 0, "frames": 500, "batches": 0, "devices": [MOUSE]}

        def publish():
            doc = {"rendered_frames": world["frames"], "input_devices": world["devices"],
                   "native_relative_motion_count": world["received"], "pointer_drawn": drawn,
                   "pointer_position": [100 + world["batches"] % 2, 100]}
            on_plane = plane
            if flip_after is not None and world["batches"] > flip_after:
                on_plane = not plane
            if plane or on_plane:
                doc["cursor_planes"] = [{"connector": "DP-1", "in_use": on_plane, "position": [1, 1],
                                         "fallback": None if on_plane else "refused"}]
            if locked_at is not None and world["batches"] >= locked_at:
                doc["native_relative_motion_count"] = None
            test.state.write_text(json.dumps(doc))
            test.write_proc(list(fds), utime=100 + world["batches"])

        class Mouse:
            def add(self):
                if devices_after_add:
                    world["devices"] = [MOUSE, MOUSE]
                publish()

            def move(self, dx, dy, count, interval_ms):
                moves.append((dx, dy, count, interval_ms))
                clock[0] += count * interval_ms / 1000
                world["batches"] += 1
                world["received"] += count - lose
                world["frames"] += count if frames is None else frames
                publish()

        def sleep(seconds):
            clock[0] += seconds

        publish()
        report = cost.measure_motion(PID, 5, self.state, "run", Mouse(), proc=self.proc,
                                     clock=lambda: clock[0], sleep=sleep, tick_hz=100)
        return report, moves

    def test_cost_per_second_and_per_motion_event(self):
        report, moves = self.run_motion(plane=False)
        self.assertEqual(report["status"], "complete")
        self.assertEqual(report["pointer"], {"mode": "composited", "flag": False, "fallback": []})
        self.assertGreaterEqual(report["interval_s"], 5)
        self.assertEqual(report["motion_events"] % 60, 0)
        self.assertGreater(report["motion_events"], 0)
        self.assertEqual(report["received_events"], report["motion_events"])
        self.assertEqual(report["drawn_frames"], report["motion_events"])
        cpu = report["cpu"]
        self.assertGreater(cpu["ms"], 0)
        self.assertAlmostEqual(cpu["ms_per_second"], cpu["ms"] / report["interval_s"], places=2)
        self.assertAlmostEqual(cpu["ms_per_motion_event"], cpu["ms"] / report["motion_events"], places=3)
        self.assertEqual(report["gpu"], {"status": "unavailable", "reasons": [], "engines": None,
                                         "busy_ms": None, "ms_per_second": None,
                                         "ms_per_motion_event": None})
        self.assertNotIn("client_frames", report)

    def test_the_motion_is_the_same_every_time_and_returns(self):
        _, moves = self.run_motion()
        # After the two moves that place the pointer, batches cancel out.
        sampled = moves[2:]
        self.assertEqual(sum(dx * n for dx, _, n, _ in sampled), 0)
        self.assertEqual(sum(dy * n for _, dy, n, _ in sampled), 0)
        self.assertEqual(moves, self.run_motion()[1])

    def test_a_pointer_on_the_plane(self):
        report, _ = self.run_motion(frames=0)
        self.assertEqual(report["pointer"], {"mode": "plane", "flag": True, "fallback": []})
        self.assertEqual((report["status"], report["drawn_frames"]), ("complete", 0))

    def test_engine_time_per_second_and_per_event(self):
        readings = iter([0, 50 * MS])
        real = cost.read_gpu

        def read_gpu(path):
            clients, problems = real(path)
            value = next(readings)
            return {("amdgpu", "0", "7"): {"gfx": value}}, problems

        with unittest.mock.patch.object(cost, "read_gpu", read_gpu):
            report, _ = self.run_motion()
        gpu = report["gpu"]
        self.assertEqual((gpu["status"], gpu["busy_ms"]), ("available", 50.0))
        self.assertAlmostEqual(gpu["ms_per_motion_event"], 50 / report["motion_events"], places=4)
        self.assertAlmostEqual(gpu["ms_per_second"], 50 / report["interval_s"], places=2)
        self.assertEqual(gpu["engines"][0]["ms_per_motion_event"], gpu["ms_per_motion_event"])

    def assert_no_cost(self, report):
        self.assertEqual(report["status"], "incomplete")
        for half in ("cpu", "gpu"):
            self.assertIsNone(report[half]["ms_per_second"])
            self.assertIsNone(report[half]["ms_per_motion_event"])

    def test_a_changed_pointer_mode_is_incomplete(self):
        # Also when both ends look alike again: every batch is looked at.
        report, _ = self.run_motion(flip_after=4)
        self.assertEqual(report["pointer"]["mode"], "mixed")
        self.assert_no_cost(report)

    def test_a_hidden_pointer_is_incomplete(self):
        report, _ = self.run_motion(plane=False, drawn=False)
        self.assertEqual(report["pointer"]["mode"], "hidden")
        self.assert_no_cost(report)

    def test_motion_the_compositor_did_not_get_is_incomplete(self):
        report, _ = self.run_motion(lose=1)
        self.assertLess(report["received_events"], report["motion_events"])
        self.assert_no_cost(report)

    def test_a_locked_session_or_a_missing_mouse_is_an_error(self):
        with self.assertRaisesRegex(cost.SampleError, "locked"):
            self.run_motion(locked_at=4)
        with self.assertRaisesRegex(cost.SampleError, "mouse"):
            self.run_motion(devices_after_add=False)


class Helper(unittest.TestCase):
    """The pipe to tuna-uinput-pointers.py, against stand-ins for it."""

    def helper(self, body):
        mouse = cost.Mouse([sys.executable, "-c", body], timeout=5)
        self.addCleanup(mouse.close)
        return mouse

    def test_one_command_one_answer_and_close_ends_it(self):
        mouse = self.helper("import sys\nfor line in sys.stdin: print('ok', flush=True)")
        mouse.add()
        mouse.move(1, -2, 3, 4)
        mouse.close()
        self.assertEqual(mouse.process.returncode, 0)

    def test_a_refusal_or_a_dead_helper_is_an_error(self):
        for body, message in (("print('error no uinput', flush=True); input()", "no uinput"),
                              ("raise SystemExit(1)", "exited")):
            with self.subTest(body=body), self.assertRaisesRegex(cost.SampleError, message):
                self.helper(body).add()


class Summary(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.out = Path(temporary.name)
        device = self.out / "sys/class/drm/card1/device"
        device.mkdir(parents=True)
        (device / "uevent").write_text("DRIVER=amdgpu\nPCI_ID=1002:73BF\nPCI_SLOT_NAME=0000:03:00.0\n")

    def summary(self):
        return cost.summary(self.out, "/dev/dri/card1", sysfs=self.out / "sys", kernel="7.1.0",
                            lspci=lambda slot: f"{slot} VGA: Some GPU")

    def test_machine_and_figures_of_every_case(self):
        (self.out / "state-direct.json").write_text(json.dumps({"display_config": {"monitors": [
            {"connector": "DP-1", "crtc_mode": "2560x1440@143.998", "mode": "x"}]}}))
        (self.out / "scanout-cost-direct.json").write_text(json.dumps({
            "status": "complete", "scanout": {"mode": "composited", "fallback": ["Refused"]},
            "cpu": {"ms_per_client_frame": 1.5},
            "gpu": {"status": "unavailable", "ms_per_client_frame": None}}))
        (self.out / "cursor-cost-plane.json").write_text(json.dumps({
            "status": "complete", "pointer": {"mode": "plane", "fallback": []}, "drawn_frames": 2,
            "cpu": {"ms_per_second": 12.5, "ms_per_motion_event": 0.1},
            "gpu": {"status": "available", "ms_per_second": 3.0, "ms_per_motion_event": 0.02}}))
        (self.out / "cursor-cost-composited.json").write_text("")
        text = self.summary()
        for part in ("Some GPU", "amdgpu", "7.1.0", "DP-1 2560x1440@143.998",
                     "scanout direct: complete, composited (Refused)", "CPU 1.5 ms per client frame",
                     "GPU unavailable", "cursor plane: complete, plane", "12.5 ms/s", "0.02 ms/event",
                     "2 frames drawn", "scanout composited: no result", "cursor composited: no result"):
            self.assertIn(part, text)


class Script(unittest.TestCase):
    """scripts/tuna-drm-cost in a copy of the checkout whose compositor,
    client, sampler, sudo and sleep are stand-ins."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.tree = Path(temporary.name)
        self.pids = self.tree / "pids"
        self.calls = self.tree / "calls"
        self.sessions = self.tree / "sessions"
        script = self.tree / "scripts/tuna-drm-cost"
        script.parent.mkdir()
        script.write_bytes((ROOT / "scripts/tuna-drm-cost").read_bytes())
        self.executable("scripts/lib/tuna-proof-session",
                        (ROOT / "scripts/lib/tuna-proof-session").read_text())
        self.executable("scripts/lib/tuna-proof-preflight", "#!/bin/sh\n")
        # A long-lived process that has a child of its own.
        forever = f"#!/bin/sh\n/bin/sleep 60 &\necho $! $$ >>{self.pids}\nexec /bin/sleep 60\n"
        self.executable("target/release/tuna-compositor",
                        forever.replace("\n", f"\necho \"compositor HW=${{TUNA_HW_CURSOR:-unset}} "
                                        f"DS=${{TUNA_DIRECT_SCANOUT:-unset}}\" >>{self.calls}\n"
                                        f"echo \"$$ ${{DBUS_SESSION_BUS_ADDRESS:-nobus}}\" >>{self.sessions}\n", 1))
        self.executable("target/release/tuna-shell-gtk", "#!/bin/sh\n")
        self.executable("target/release/examples/tuna-scanout-client", forever)
        self.executable("bin/sudo", "#!/bin/sh\n")
        # The session bus: prints its address where it is asked to, then stays.
        self.executable("bin/dbus-daemon", f"""#!/usr/bin/env python3
import os, sys, time
open({str(self.pids)!r}, "a").write(str(os.getpid()) + chr(10))
os.write(int(sys.argv[-1].split("=")[1]), b"unix:path=/stand-in" + bytes([10]))
time.sleep(60)
""")
        self.executable("bin/sleep", "#!/bin/sh\nexec /bin/sleep 0.2\n")
        self.executable("scripts/lib/drm_frame_cost.py", f"""import sys
open({str(self.calls)!r}, "a").write(" ".join(sys.argv[1:]) + chr(10))
sys.exit("--label composited " in " ".join(sys.argv) + " " and "--client-log" in sys.argv)
""")
        (self.tree / "evdev.py").write_text("")
        (self.tree / "card1").write_text("")

    def executable(self, name, text):
        path = self.tree / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(0o755)

    def test_every_case_runs_and_nothing_is_left_behind(self):
        env = {**os.environ, "PATH": f"{self.tree / 'bin'}:{os.environ['PATH']}",
               "PYTHONPATH": str(self.tree), "TUNA_HW_CURSOR": "1",
               "TUNA_DIRECT_SCANOUT": "1"}
        done = subprocess.run(["bash", str(self.tree / "scripts/tuna-drm-cost"), str(self.tree / "card1"),
                               str(self.tree / "out")], env=env, capture_output=True, text=True, timeout=120)
        calls = self.calls.read_text().splitlines()
        # The composited scanout case fails; the others still run.
        self.assertEqual(done.returncode, 1, done.stderr)
        self.assertEqual([line for line in calls if line.startswith("compositor")],
                         ["compositor HW=1 DS=1", "compositor HW=1 DS=0",
                          "compositor HW=1 DS=unset", "compositor HW=unset DS=unset"])
        samples = [line.split("--label ")[1].split()[0] for line in calls if "--label" in line]
        self.assertEqual(samples, ["direct", "composited", "plane", "composited"])
        self.assertEqual(sum("--motion" in line for line in calls), 2)
        self.assertIn("--summary", calls[-1])
        # Each sample is of the compositor itself, which had a session bus.
        sessions = [line.split() for line in self.sessions.read_text().splitlines()]
        self.assertEqual([line.split("--pid ")[1].split()[0] for line in calls if "--pid" in line],
                         [pid for pid, _ in sessions])
        self.assertNotIn("nobus", [bus for _, bus in sessions])
        for pid in self.pids.read_text().split():
            stat = Path("/proc") / pid / "stat"
            alive = stat.exists() and stat.read_text().rsplit(")", 1)[1].split()[0] != "Z"
            self.assertFalse(alive, f"process {pid} was left behind")


if __name__ == "__main__":
    unittest.main()
