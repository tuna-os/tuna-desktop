#!/usr/bin/env python3
"""tuna-package-sleep reads each source, takes deltas and compares phases."""

import json
import subprocess
import sys
import tempfile
import unittest
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-package-sleep"
loader = SourceFileLoader("tuna_package_sleep", str(SCRIPT))
sleep = module_from_spec(spec_from_loader(loader.name, loader))
loader.exec_module(sleep)

CSTATES = "Package C2 : {}\nPackage C3 : {}\nPackage C6 : {}\nPackage C10 : {}\n"
GATING = (
    "PMC0:PCH IP: 0  - PMC                             \tState: On\n"
    "PMC0:PCH IP: 1  - XHCI                            \tState: Off\n"
    "PMC1:PCH IP: 2  - HDA_PGD0                        \tState: On\n"
)
INTERRUPTS = (
    "           CPU0       CPU1\n"
    " 16:          5          0  IR-IO-APIC   16-fasteoi   i801_smbus\n"
    "170:        {}        {}  IR-PCI-MSI-0000:00:02.0    0-edge      i915\n"
)


def write(root, path, text):
    target = root / path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(text)


def machine(root, c2=1000, c3=0, c6=1_000_000, c10=0, energy=5_000_000, irq=(100, 200)):
    write(root, "sys/kernel/debug/pmc_core/package_cstate_show", CSTATES.format(c2, c3, c6, c10))
    write(root, "sys/kernel/debug/pmc_core/pch_ip_power_gating_status", GATING)
    write(root, "sys/class/powercap/intel-rapl:0/energy_uj", f"{energy}\n")
    write(root, "sys/class/powercap/intel-rapl:0/max_energy_range_uj", "100000000\n")
    write(root, "proc/interrupts", INTERRUPTS.format(*irq))
    write(root, "sys/class/power_supply/AC/type", "Mains\n")
    write(root, "sys/class/power_supply/AC/online", "0\n")
    write(root, "sys/bus/usb/devices/usb1/idVendor", "1d6b\n")
    write(root, "sys/bus/usb/devices/3-1/idVendor", "18d1\n")
    write(root, "sys/bus/usb/devices/3-1/idProduct", "4ee7\n")
    write(root, "sys/bus/usb/devices/3-1/product", "Phone\n")
    write(root, "sys/bus/usb/devices/3-1:1.0/bInterfaceClass", "ff\n")


def phase(label, c2=10.0, c8=0.0, power="battery", usb=()):
    return {"label": label, "power_source": power, "rapl_watts": 4.9, "i915_irqs_per_s": 0.0,
            "residency_percent": {"Package C2": c2, "Package C8": c8},
            "usb_devices": list(usb), "powered_blocks": ["PMC0 XHCI"]}


class Readings(unittest.TestCase):
    def test_sources_are_parsed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            machine(root)
            self.assertEqual(sleep.cstates(root)["Package C6"], 1_000_000)
            self.assertEqual(sleep.i915_irqs(root), 300)
            self.assertEqual(sleep.power_source(root), "battery")
            self.assertEqual(sleep.usb_devices(root), ["3-1 18d1:4ee7 Phone"])
            self.assertEqual(sleep.powered_blocks(root), ["PMC0 PMC", "PMC1 HDA_PGD0"])

    def test_measure_takes_deltas_over_the_window(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            machine(root, energy=99_000_000)
            waits = []

            def wait(seconds):
                waits.append(seconds)
                if len(waits) == 2:  # the window; the counter wraps during it
                    machine(root, c2=3_001_000, c6=1_300_000, energy=49_000_000, irq=(400, 200))

            result = sleep.measure(root, "off", settle=8, seconds=30, wait=wait, clock=iter([0, 30]).__next__)
            self.assertEqual(waits, [8, 30])
            self.assertEqual(result["residency_percent"],
                             {"Package C2": 10.0, "Package C3": 0.0, "Package C6": 1.0, "Package C10": 0.0})
            self.assertAlmostEqual(result["rapl_watts"], 50 / 30, places=3)
            self.assertEqual(result["i915_irqs_per_s"], 10.0)

    def test_missing_sources_are_unreadable(self):
        with tempfile.TemporaryDirectory() as directory:
            result = sleep.measure(Path(directory), "none", settle=0, seconds=1, wait=lambda _: None)
            for key in ("power_source", "rapl_watts", "i915_irqs_per_s", "residency_percent",
                        "usb_devices", "powered_blocks"):
                self.assertEqual(result[key], "unreadable", key)
            self.assertIn("unreadable", sleep.compare([result]))


class Compare(unittest.TestCase):
    def test_deepest_state(self):
        self.assertEqual(sleep.deepest(phase("a", c8=20.0)), "C8")
        self.assertEqual(sleep.deepest(phase("a", c8=0.5)), "C2")  # a blip is not reached
        self.assertEqual(sleep.deepest(phase("a", c2=0.0)), "none")
        self.assertEqual(sleep.deepest({"residency_percent": "unreadable"}), "unreadable")

    def test_blocker_needs_a_change_in_depth(self):
        report = sleep.compare([phase("phone", usb=["3-1 x"]), phase("no-usb", c8=40.0),
                                phase("wifi-off", c8=60.0)])
        self.assertIn("phone -> no-usb: deepest state C2 -> C8: the change is a blocker", report)
        self.assertIn("no-usb -> wifi-off: deepest state stayed C8: not shown to be a blocker", report)

    def test_no_blocker_across_power_sources_or_unreadable(self):
        report = sleep.compare([phase("ac", power="AC"), phase("battery", c8=40.0)])
        self.assertIn("ac -> battery: not comparable", report)
        self.assertNotIn("is a blocker", report)
        broken = dict(phase("broken"), residency_percent="unreadable")
        self.assertIn("a -> broken: not comparable", sleep.compare([phase("a"), broken]))

    def test_command_compares_a_directory_in_run_order(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "root"
            out = Path(directory) / "out"
            for label in ("z-first", "a-second"):
                subprocess.run([sys.executable, str(SCRIPT), "measure", label, "--settle", "0",
                                "--seconds", "0.01", "--out", str(out), "--root", str(root)],
                               capture_output=True, check=True)
            saved = [json.loads(path.read_text()) for path in out.glob("*.json")]
            self.assertEqual(len(saved), 2)
            report = subprocess.run([sys.executable, str(SCRIPT), "compare", str(out)],
                                    capture_output=True, text=True, check=True).stdout
            self.assertIn("z-first -> a-second", report)

    def test_bad_window_is_refused(self):
        result = subprocess.run([sys.executable, str(SCRIPT), "measure", "x", "--seconds", "0"],
                                capture_output=True)
        self.assertEqual(result.returncode, 2)


class RunOrder(unittest.TestCase):
    """The documented commands must not leave the laptop dark or changed."""

    @classmethod
    def setUpClass(cls):
        text = (SCRIPT.parents[1] / "docs/benchmarks.md").read_text()
        cls.section = text.split("## Package sleep (C-states)")[1].split("\n## ")[0]
        cls.lines = [line.strip() for line in cls.section.splitlines()]

    def test_console_blank_is_lifted_by_the_same_command(self):
        blank = "> /sys/class/graphics/fb0/blank"
        blanking = [line for line in self.lines if f"echo 4 {blank}" in line]
        self.assertEqual(len(blanking), 2)
        for line in blanking:
            self.assertTrue(line.endswith(f"; echo 0 {blank}'"), line)

    def test_display_off_asks_for_the_password_first_and_turns_it_back_on(self):
        # sudo's timestamp can expire between phases: no prompt on a dark screen.
        off = [line for line in self.lines if "display 3" in line]
        self.assertTrue(off)
        for line in off:
            self.assertTrue(line.startswith("sudo -v && "), line)
            self.assertIn("; display 0", line)

    def test_what_a_step_stops_is_started_again(self):
        for stop, start in (("nmcli radio wifi off", "nmcli radio wifi on"),
                            ("isolate multi-user.target", "isolate graphical.target")):
            self.assertIn(start, self.section.split(stop, 1)[1])


if __name__ == "__main__":
    unittest.main()
