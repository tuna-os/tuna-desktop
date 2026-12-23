#!/usr/bin/python3
"""H-TABLET-CYCLE's oracle and its emulated external tablet.

scripts/tuna-hotplug-stress presses a stylus's switch-monitor button on a
three-connector vkms card; scripts/lib/tuna_tablet_cycle.py decides whether
the outputs the tablet went to are Mutter's cycle. These tests need neither.
"""
import importlib.util
from pathlib import Path
import sys
import types
import unittest
from unittest import mock

LIB = Path(__file__).resolve().parent.parent / "lib"
sys.path.insert(0, str(LIB))
from tuna_tablet_cycle import check_cycle, landing  # noqa: E402


def presses(order, start=0):
    """A tablet that goes round `order`, one output a press."""
    at = [start - 1]

    def press():
        at[0] = (at[0] + 1) % len(order)
        return order[at[0]]
    return press


class CycleTest(unittest.TestCase):
    def test_every_output_and_the_span_in_a_steady_order_pass(self):
        for start in range(4):
            order = check_cycle(presses(["A", "C", "B", None], start), ["A", "B", "C"])
            self.assertEqual(sorted(order, key=str), ["A", "B", "C", None])

    def test_a_skipped_output_fails(self):
        with self.assertRaisesRegex(RuntimeError, "not each of"):
            check_cycle(presses(["A", "B", None]), ["A", "B", "C"])

    def test_a_skipped_span_fails(self):
        with self.assertRaisesRegex(RuntimeError, "not each of"):
            check_cycle(presses(["A", "B", "C"]), ["A", "B", "C"])

    def test_an_unplugged_output_in_the_cycle_fails(self):
        with self.assertRaisesRegex(RuntimeError, "not each of"):
            check_cycle(presses(["A", "B", "C", None]), ["A", "B"])

    def test_a_second_lap_in_another_order_fails(self):
        laps = iter(["A", "B", None, "B", "A", None])
        with self.assertRaisesRegex(RuntimeError, "second lap"):
            check_cycle(lambda: next(laps), ["A", "B"])


class LandingTest(unittest.TestCase):
    RECTS = {"A": [0, 0, 1000, 800], "B": [1000, 0, 500, 400]}

    def test_an_output_takes_the_whole_tablet(self):
        self.assertEqual(landing(self.RECTS, "B", 0.25, 0.5), (1125, 200))

    def test_the_span_is_every_outputs_extent(self):
        self.assertEqual(landing(self.RECTS, None, 0.25, 0.5), (375, 400))


class EmulatorModelTest(unittest.TestCase):
    """The uinput devices each model creates, through a recording evdev."""

    def devices(self, model):
        created = []

        class Codes:
            def __getattr__(self, name):
                return hash(name) & 0xFFFF

        class UInput:
            def __init__(self, _capabilities, **identity):
                created.append(identity)

        evdev = types.ModuleType("evdev")
        evdev.AbsInfo, evdev.UInput, evdev.ecodes = tuple, UInput, Codes()
        evdev.AbsInfo = lambda *values: values
        with mock.patch.dict(sys.modules, {"evdev": evdev}):
            spec = importlib.util.spec_from_file_location("tuna_uinput_tablet", LIB / "tuna-uinput-tablet.py")
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            with mock.patch.object(module.threading, "Thread"):
                module.Tablet(module.MODELS[model])
        return [d for d in created if "vendor" in d]

    def test_the_cintiq_is_a_display_pen_and_a_pad(self):
        pen, pad = self.devices("cintiq-22hd")
        self.assertEqual((pen["name"], pad["name"]), ("Wacom Cintiq 22HD Pen", "Wacom Cintiq 22HD Pad"))
        self.assertEqual((pen["product"], pad["product"]), (0x00FA, 0x00FA))
        self.assertEqual(pen["phys"], pad["phys"])
        self.assertEqual(len(pen["input_props"]), 1)

    def test_the_intuos_is_an_external_pen(self):
        (pen,) = self.devices("intuos-pro-m")
        self.assertEqual((pen["name"], pen["vendor"], pen["product"]), ("Wacom Intuos Pro M Pen", 0x056A, 0x0357))
        # INPUT_PROP_DIRECT would make it a tablet on a display.
        self.assertEqual(pen["input_props"], [])


if __name__ == "__main__":
    unittest.main()
