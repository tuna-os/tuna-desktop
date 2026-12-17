#!/usr/bin/env python3
"""Unit tests of scripts/lib/hw_qualify.py (#1049)."""
from pathlib import Path
import sys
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


if __name__ == "__main__":
    unittest.main()
