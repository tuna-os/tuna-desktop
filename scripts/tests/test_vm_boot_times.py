#!/usr/bin/env python3
"""The lifecycle leg's wall times (#3725): tuna-vm-lane records each boot and
the tour, also for a boot that fails; no VM."""
import importlib.machinery
import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
loader = importlib.machinery.SourceFileLoader("tuna_vm_lane", str(ROOT / "scripts/tuna-vm-lane"))
lane = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(lane)


class Clock:
    def __init__(self):
        self.now = 100.0

    def __call__(self):
        return self.now


class BootTimes(unittest.TestCase):
    def repeat(self, out, returncodes, seconds, tour_seconds=None, manifests=True):
        clock = Clock()

        def boot(command, check):
            target = Path(command[command.index("--out") + 1])
            index = boot.calls
            boot.calls += 1
            target.mkdir(parents=True, exist_ok=True)
            clock.now += seconds[index]
            if "--tour" in command and tour_seconds is not None:
                (target / "tour-time.json").write_text(json.dumps({"seconds": tour_seconds}))
            if manifests:
                (target / "manifest.json").write_text(json.dumps({"assertions": {
                    "V-DRM": {"pass": returncodes[index] == 0, "detail": "d"}}}))
            return SimpleNamespace(returncode=returncodes[index])

        boot.calls = 0
        args = SimpleNamespace(out=str(out), boots=len(returncodes), disk="disk.raw", timeout=900, tour=True,
                               strip_image=None, published=False, require_kvm=False, meta=[])
        with patch.object(lane.subprocess, "run", boot), patch.object(lane.time, "monotonic", clock):
            lane.repeat_boots(args)

    def times(self, out):
        return json.loads((Path(out) / "boot-times.json").read_text())

    def test_every_boot_and_the_tour(self):
        with tempfile.TemporaryDirectory() as out:
            self.repeat(out, [0] * 5, [10, 20, 30, 40, 500], tour_seconds=321.0)
            self.assertEqual(self.times(out), {
                "boots": [{"boot": n, "returncode": 0, "seconds": s}
                          for n, s in enumerate([10, 20, 30, 40, 500], 1)],
                "tour_seconds": 321.0})

    def test_a_failed_boot_records_its_time_and_fails_the_lane(self):
        with tempfile.TemporaryDirectory() as out:
            with self.assertRaises(SystemExit) as failure:
                self.repeat(out, [0, 1], [10, 77])
            self.assertIn("repeated boot gate failed", str(failure.exception))
            self.assertEqual(self.times(out)["boots"][1], {"boot": 2, "returncode": 1, "seconds": 77})
            self.assertIsNone(self.times(out)["tour_seconds"])

    def test_a_boot_without_a_manifest_still_records_its_time(self):
        with tempfile.TemporaryDirectory() as out:
            with self.assertRaises(SystemExit):
                self.repeat(out, [1, 0], [42, 0], manifests=False)
            self.assertEqual(self.times(out)["boots"], [{"boot": 1, "returncode": 1, "seconds": 42}])

    def test_the_tour_time_survives_a_failing_tour(self):
        clock = Clock()

        def tour():
            clock.now += 12
            raise RuntimeError("tour broke")

        with tempfile.TemporaryDirectory() as out, patch.object(lane.time, "monotonic", clock):
            with self.assertRaises(RuntimeError):
                lane.timed_tour(out, tour)
            self.assertEqual(json.loads((Path(out) / "tour-time.json").read_text()), {"seconds": 12})


if __name__ == "__main__":
    unittest.main()
