#!/usr/bin/env python3
"""Unit tests of scripts/lib/hw_qualify.py (#1049, #2295). No test resets a GPU:
the gpu-reset ones run on fake sysfs/debugfs trees and fixture logs."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import hw_qualify as hq  # noqa: E402


def record(driver="amdgpu", renderer="AMD Radeon RX 7600", skip=()):
    steps = {n: {"result": "pass"} for n in hq.STEPS if n not in skip}
    steps["perf-gnome"] = {"result": "pass", "metrics": {"cpu": 2.0, "frames": 10, "name": "x"}}
    steps["perf-tuna"] = {"result": "pass", "metrics": {"cpu": 1.0, "frames": 5, "other": 1}}
    return {"schema": hq.SCHEMA, "date": "2026-12-01", "steps": steps, "environment": {
        "kernel": "6.12", "dmi": {"sys_vendor": "A", "product_name": "B", "bios_version": "1"},
        "renderer": renderer, "outputs": [{"connector": "card0-DP-1", "status": "connected"}],
        "gpus": [{"card": "card0", "vendor_id": "0x1002", "device_id": "0x7480", "driver": driver,
                  "class": hq.gpu_class("0x1002", driver)}]}}


class HwQualify(unittest.TestCase):
    def test_complete_hardware_record_is_publishable(self):
        self.assertEqual(hq.problems(record()), [])

    def test_software_renderer_is_rejected(self):
        self.assertTrue(any("software" in p for p in hq.problems(record(renderer="llvmpipe (LLVM 19)"))))

    def test_virtual_gpu_is_rejected(self):
        self.assertTrue(any("virtual" in p for p in hq.problems(record(driver="bochs-drm"))))

    def test_missing_step_is_reported(self):
        self.assertEqual(hq.problems(record(skip=("suspend-resume",))), ["step suspend-resume missing"])

    def test_gpu_classes(self):
        self.assertEqual(hq.gpu_class("0x10de", "nvidia"), "nvidia-proprietary")
        self.assertEqual(hq.gpu_class("0x10de", "nouveau"), "nvidia-nouveau")
        self.assertEqual(hq.gpu_class("0x8086", "i915"), "intel")

    def test_ratios_use_shared_numeric_metrics_only(self):
        self.assertEqual(hq.perf_ratios(record()), {"cpu": 0.5, "frames": 0.5})
        self.assertEqual(hq.matrix_row(record())["median_ratio"], 0.5)

    def test_step_validation(self):
        with self.assertRaises(ValueError):
            hq.validate_step("bogus", "pass")
        with self.assertRaises(ValueError):
            hq.validate_step("hotplug", "maybe")


RECOVERED = "tuna-compositor: drm: gpu reset: recovered (status=innocent, robust=true)"
PANIC = "thread 'main' panicked at crates/compositor/src/drm.rs:1:1:"


def journal(*messages, comm="tuna-compositor", pid="100"):
    return "\n".join(json.dumps({"MESSAGE": m, "_COMM": comm, "_PID": pid,
                                 "__REALTIME_TIMESTAMP": "1700000000000000"}) for m in messages)


class FakeHost(hq.GpuResetHost):
    """An amdgpu machine in a temporary directory, with a clock of its own."""

    def __init__(self, root, driver="amdgpu", debugfs=True, uid=0, messages=(RECOVERED,), after=(100,)):
        self.drm, self.debugfs = Path(root) / "drm", Path(root) / "dri"
        drivers = Path(root) / "drivers" / driver
        drivers.mkdir(parents=True)
        (self.drm / "card1/device").mkdir(parents=True)
        (self.drm / "card1/device/driver").symlink_to(drivers)
        (self.debugfs / "1").mkdir(parents=True)
        if debugfs:
            (self.debugfs / "1/amdgpu_gpu_recover").write_text("0\n")
        self.uid, self.messages, self.after = uid, messages, after
        self.reads, self.clock = [], 1700000000.0

    def euid(self):
        return self.uid

    def trigger(self, path):
        self.reads.append(path)
        return super().trigger(path)

    def compositor_pids(self, uid):
        return list(self.after) if self.reads else [100]

    def journal(self, uid, since):
        return journal(*self.messages) if self.reads else ""

    def kernel_log(self, since):
        return "amdgpu 0000:03:00.0: GPU reset(1) succeeded!"

    def versions(self):
        return {"kernel": "7.0.0", "mesa": "26.0.1"}

    def now(self):
        return self.clock

    def sleep(self, seconds):
        self.clock += seconds


class GpuReset(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.dir = self.root / "record"
        self.dir.mkdir()
        self.rec = record()

    def reset(self, host, state="unlocked", card="card1", yes=True):
        hq.gpu_reset(self.rec, self.dir, state, card, 1000, yes, host, save=lambda: None)
        return self.rec["steps"][f"gpu-reset-{state}"]

    def refused(self, host, why, **kw):
        before = json.dumps(self.rec)
        with self.assertRaisesRegex(hq.Refused, why):
            self.reset(host, **kw)
        self.assertEqual(host.reads, [], "a refusal must not read the trigger file")
        self.assertEqual(json.dumps(self.rec), before)
        self.assertEqual(list(self.dir.iterdir()), [])

    def test_one_recovery_line_passes_and_is_recorded(self):
        host = FakeHost(self.root)
        step = self.reset(host)
        self.assertEqual(len(host.reads), 1)
        self.assertEqual((step["result"], step["recoveries"]),
                         ("pass", [{"status": "innocent", "robust": "true"}]))
        self.assertEqual((step["recovery_count"], step["pid_before"], step["pids_after"]), (1, 100, [100]))
        self.assertEqual((step["kernel"], step["mesa"]), ("7.0.0", "26.0.1"))
        self.assertIsNone(step["observation"])
        self.assertIn(RECOVERED, (self.dir / "gpu-reset-unlocked-compositor.log").read_text())
        self.assertIn("GPU reset", (self.dir / "gpu-reset-unlocked-kernel.log").read_text())

    def test_any_status_value_is_accepted(self):
        step = self.reset(FakeHost(self.root, messages=(RECOVERED.replace("innocent", "none"),)), state="locked")
        self.assertEqual((step["result"], step["recoveries"][0]["status"]), ("pass", "none"))

    def test_no_recovery_line_fails_after_a_bounded_wait(self):
        host = FakeHost(self.root, messages=())
        step = self.reset(host)
        self.assertEqual(step["result"], "fail")
        self.assertIn("no recovery line", step["reason"])
        self.assertLessEqual(host.clock - 1700000000.0, hq.RESET_WAIT + hq.RESET_SETTLE + 2)

    def test_two_recovery_lines_fail(self):
        step = self.reset(FakeHost(self.root, messages=(RECOVERED, RECOVERED)))
        self.assertEqual((step["result"], step["recovery_count"]), ("fail", 2))
        self.assertIn("2 recovery lines", step["reason"])

    def test_a_changed_pid_fails(self):
        step = self.reset(FakeHost(self.root, after=(200,)))
        self.assertEqual((step["result"], step["pids_after"]), ("fail", [200]))
        self.assertIn("100", step["reason"])

    def test_a_panic_fails(self):
        step = self.reset(FakeHost(self.root, messages=(RECOVERED, PANIC)))
        self.assertEqual(step["result"], "fail")
        self.assertIn("panicked", step["reason"])

    def test_an_unreadable_journal_fails(self):
        host = FakeHost(self.root)
        host.journal = lambda uid, since: None
        step = self.reset(host)
        self.assertEqual(step["result"], "fail")
        self.assertIn("journal", step["reason"])

    def test_a_failed_trigger_is_the_reason(self):
        host = FakeHost(self.root, messages=())

        def denied(path):
            raise PermissionError("Operation not permitted")
        host.trigger = denied
        self.assertIn("not permitted", self.reset(host)["reason"])

    def test_the_record_says_fail_while_the_reset_is_in_flight(self):
        # A reset can hang the machine: what is on disk then must not be a gap.
        host, saved = FakeHost(self.root), []
        hq.gpu_reset(self.rec, self.dir, "unlocked", "card1", 1000, True, host,
                     save=lambda: saved.append((len(host.reads), self.rec["steps"]["gpu-reset-unlocked"]["result"])))
        self.assertEqual(saved, [(0, "fail"), (1, "pass")])

    def test_refuses_without_yes(self):
        self.refused(FakeHost(self.root), "unsaved work", yes=False)

    def test_refuses_without_root(self):
        self.refused(FakeHost(self.root, uid=1000), "root")

    def test_refuses_when_debugfs_is_closed_to_this_user(self):
        # /sys/kernel/debug is root's alone; before Python 3.14 Path.exists() raises there.
        host = FakeHost(self.root, uid=1000)
        host.debugfs.chmod(0)
        self.addCleanup(host.debugfs.chmod, 0o700)
        self.refused(host, "unsaved work", yes=False)
        self.refused(host, "root")

    def test_refuses_a_card_that_is_not_amdgpu(self):
        self.refused(FakeHost(self.root, driver="i915"), "i915")

    def test_refuses_without_the_debugfs_file(self):
        self.refused(FakeHost(self.root, debugfs=False), "amdgpu_gpu_recover")

    def test_refuses_a_bad_card_name(self):
        self.refused(FakeHost(self.root), "cardN", card="card1-DP-1")

    def test_refuses_without_exactly_one_compositor(self):
        for pids in ([], [100, 101]):
            host = FakeHost(self.root / str(len(pids)))
            host.compositor_pids = lambda uid, pids=pids: pids
            self.refused(host, "one tuna-compositor")

    def test_refuses_to_replace_a_recorded_reset(self):
        host = FakeHost(self.root)
        self.reset(host)
        with self.assertRaisesRegex(hq.Refused, "already"):
            self.reset(host)
        self.assertEqual(len(host.reads), 1)

    def test_other_processes_lines_are_not_the_compositors(self):
        text = "\n".join([journal(PANIC, comm="wgpu-app", pid="7"), journal(RECOVERED), "not json"])
        self.assertEqual([m for _, _, m in hq.compositor_lines(text)], [RECOVERED])
        # A line journald gives as bytes, and one it dropped as too long.
        text = journal(list(PANIC.encode()), None)
        self.assertEqual([m for _, _, m in hq.compositor_lines(text)], [PANIC, ""])

    def test_compositor_pids_skip_the_dead_the_dying_and_children(self):
        def proc(pid, name="tuna-compositor", state="S (sleeping)", uid=1000, ppid=1, core=0):
            (self.root / "proc" / str(pid)).mkdir(parents=True)
            (self.root / "proc" / str(pid) / "status").write_text(
                f"Name:\t{name}\nState:\t{state}\nPPid:\t{ppid}\n"
                f"Uid:\t{uid}\t{uid}\t{uid}\t{uid}\nCoreDumping:\t{core}\n")
        proc(10)
        proc(11, ppid=10)
        proc(12, state="Z (zombie)")
        proc(13, core=1)
        proc(14, uid=42)
        proc(15, name="tuna-shell-gtk")
        self.assertEqual(hq.compositor_pids(1000, self.root / "proc"), [10])

    def test_mesa_version(self):
        self.assertEqual(hq.mesa_version("OpenGL core profile version: 4.6 (Core Profile) Mesa 26.0.1-arch1\n"),
                         "26.0.1-arch1")
        self.assertIsNone(hq.mesa_version("EGL vendor string: Mesa Project"))
        self.assertIsNone(hq.mesa_version(None))

    def test_observation_is_stored_and_needs_a_reset_first(self):
        with self.assertRaisesRegex(hq.Refused, "no gpu-reset-unlocked"):
            hq.gpu_reset_observe(self.rec, "unlocked", "pass", "all drew again")
        self.reset(FakeHost(self.root))
        with self.assertRaisesRegex(hq.Refused, "--note"):
            hq.gpu_reset_observe(self.rec, "unlocked", "pass", " ")
        hq.gpu_reset_observe(self.rec, "unlocked", "pass", "all drew again")
        self.assertEqual(self.rec["steps"]["gpu-reset-unlocked"]["observation"],
                         {"result": "pass", "note": "all drew again"})

    def test_a_reset_without_its_observation_is_not_a_pass(self):
        def cell(result, observed):
            return hq.gpu_reset_cell({"result": result,
                                      "observation": observed and {"result": observed, "note": "n"}})
        self.assertEqual(cell("pass", None), "unobserved")
        self.assertEqual(cell("pass", "pass"), "pass")
        self.assertEqual(cell("pass", "fail"), "fail")
        self.assertEqual(cell("fail", None), "fail")
        self.assertEqual(cell("fail", "pass"), "fail")

    def test_report_with_and_without_the_optional_steps(self):
        self.assertEqual(hq.problems(self.rec), [])
        self.assertNotIn("gpu-reset", hq.markdown(hq.matrix_row(self.rec)))
        self.reset(FakeHost(self.root))
        self.assertEqual(hq.problems(self.rec), [])
        self.assertIn("gpu-reset-unlocked unobserved", hq.markdown(hq.matrix_row(self.rec)))
        hq.gpu_reset_observe(self.rec, "unlocked", "pass", "all drew again")
        row = hq.markdown(hq.matrix_row(self.rec))
        self.assertIn("gpu-reset-unlocked pass", row)
        self.assertNotIn("gpu-reset-locked", row)

    def test_step_cannot_record_a_gpu_reset(self):
        with self.assertRaises(ValueError):
            hq.validate_step("gpu-reset-unlocked", "pass")

    def cli(self, *args):
        # Never with --yes: this is the real host.
        self.assertNotIn("--yes", args)
        tool = Path(__file__).resolve().parents[1] / "tuna-hw-qualify"
        return subprocess.run([sys.executable, str(tool), "gpu-reset", str(self.dir), *args],
                              capture_output=True, text=True)

    def test_cli_refuses_without_yes_and_records_an_observation(self):
        path = self.dir / "record.json"
        path.write_text(json.dumps(self.rec))
        out = self.cli("--state", "unlocked", "--card", "card1", "--uid", "1000")
        self.assertEqual(out.returncode, 2)
        self.assertIn("unsaved work", out.stderr)
        self.assertEqual(json.loads(path.read_text()), self.rec)
        self.reset(FakeHost(self.root))
        path.write_text(json.dumps(self.rec))
        out = self.cli("--state", "unlocked", "--observed", "fail", "--note", "xterm stayed blank")
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertEqual(json.loads(path.read_text())["steps"]["gpu-reset-unlocked"]["observation"]["result"], "fail")

    def test_cli_wants_a_directory_made_by_init(self):
        out = self.cli("--state", "locked", "--card", "card1", "--uid", "1000")
        self.assertEqual(out.returncode, 2)
        self.assertIn("init", out.stderr)


if __name__ == "__main__":
    unittest.main()
