"""Harness logic of V-BACKGROUND-SUSPEND (P-ST-08, #360).

A fake guest, clock and framebuffer only: no suspend and no pixels of Tuna's;
the marlin-vm lane proves the gate.
"""
import ast
import json
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock
from xml.etree import ElementTree

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts" / "lib"), str(Path(__file__).parent)]

import vm_background_suspend as suspend  # noqa: E402
import vm_desktop_gates as gates  # noqa: E402
from test_vm_desktop_gates import PictureDesktop, load_guest  # noqa: E402

LANE = ROOT / "scripts" / "tuna-vm-lane"


class SuspendDesktop(PictureDesktop):
    """The guest around one S3: its clock runs on while it sleeps, and it
    wakes locked."""

    def __init__(self, now, quirk=None):
        super().__init__(now, quirk)
        self.status, self.locked, self.boundary, self.woke = "running", False, None, False

    def cmd(self, name, **arguments):
        if name == "query-status":
            return {"status": self.status}
        if name == "system_wakeup":
            self.status, self.woke = "running", True
            return {}
        return super().cmd(name, **arguments)

    def run(self, action, *args, timeout=30):
        if action == "suspend":
            return {"scheduled": "logind Manager.Suspend(false)"}
        if action == "gates-wallpaper" and args[0] == "suspend-slideshow":
            start = int(self.clock()) - (suspend.HOLD_SECONDS - suspend.LEAD_SECONDS)
            self.boundary = start + suspend.HOLD_SECONDS
            return {"uri": "file:///run/fixture/suspend.xml", "start": start, "boundary": self.boundary}
        return super().run(action, *args, timeout=timeout)

    def read_ppm(self, _path):
        if self.settings["picture-uri"].rsplit("/", 1)[1] != "suspend.xml":
            return super().read_ppm(_path)
        width, height = gates.WIDTH, gates.HEIGHT
        if self.quirk == "fallback" and self.woke:
            return width, height, bytes(gates.MAGENTA) * (width * height)
        night = self.clock() >= self.boundary and not (self.quirk == "stale" and self.woke)
        shown = dict(self.settings)
        self.settings["picture-uri"] = f"file:///run/fixture/{'night.svg' if night else 'day.png'}"
        try:
            return super().read_ppm(_path)
        finally:
            self.settings.update(shown)


class BackgroundSuspend(unittest.TestCase):
    def run_gate(self, quirk=None):
        now, records, events = [0.0], {}, []
        desktop = SuspendDesktop(now, quirk)

        def sleep(seconds):
            now[0] += seconds

        def monotonic():
            now[0] += 0.2
            return now[0]

        def suspend_and_check(request, asleep, record_to):
            if quirk == "slow-setup":
                now[0] += suspend.LEAD_SECONDS
            request()
            events.append("requested")
            desktop.locked = True
            if quirk == "never-suspended":
                raise RuntimeError("real suspend did not occur")
            desktop.status = "suspended"
            if quirk == "dies-asleep":
                raise RuntimeError("screendump failed")
            if quirk != "no-hold":
                asleep()
            desktop.cmd("system_wakeup")
            record_to("V-BACKGROUND-SUSPEND", quirk != "exposed", "first state locked")

        def unlock():
            desktop.locked = False

        def record(gate, ok, detail):
            self.assertNotIn(gate, records, "one verdict per gate")
            records[gate] = (ok, detail)

        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", sleep), \
                mock.patch("time.monotonic", monotonic):
            suspend.run(desktop, desktop, out, record, desktop.read_ppm, suspend_and_check, unlock)
            report = json.loads(Path(out, "background-suspend.json").read_text())
        self.assertEqual(list(records), [suspend.GATE])
        # Pass or fail, the guest is as it was: awake, unlocked, its own keys.
        self.assertEqual(desktop.status, "running")
        self.assertFalse(desktop.locked)
        self.assertEqual(desktop.settings, desktop.ORIGINAL)
        self.assertEqual(desktop.workspace, 0)
        self.assertIsNone(desktop.files)
        return desktop, report, *records[suspend.GATE]

    def test_the_night_picture_after_a_sleep_across_the_boundary_passes(self):
        desktop, report, ok, detail = self.run_gate()
        self.assertTrue(ok, detail)
        self.assertLess(report["requested"], report["boundary"])
        self.assertGreater(report["woke"], report["boundary"])
        used = {key for key, value in desktop.sets if value.endswith("suspend.xml")}
        self.assertEqual(used, {"picture-uri", "picture-uri-dark"})
        self.assertIn(("picture-options", "zoom"), desktop.sets)

    def test_each_fault_fails(self):
        for quirk, message in (("stale", "day picture"), ("fallback", "primary-color"),
                               ("no-hold", "slide boundary"), ("never-suspended", "did not occur"),
                               ("dies-asleep", "screendump failed"), ("slow-setup", "too near"),
                               ("exposed", "first state locked")):
            with self.subTest(quirk):
                _, _, ok, detail = self.run_gate(quirk)
                self.assertFalse(ok)
                self.assertIn(message, detail)

    def test_the_verdict_needs_every_link(self):
        _, report, ok, detail = self.run_gate()
        self.assertTrue(ok, detail)
        self.assertEqual(suspend.problems(report), [])
        for name, change, message in (
                ("no real suspend", {"suspended": False}, "SUSPENDED"),
                ("woke before the boundary", {"woke": report["boundary"] - 1}, "slide boundary"),
                ("never woke", {"woke": None}, "slide boundary"),
                ("asked after the boundary", {"requested": report["boundary"] + 1}, "slide boundary"),
                ("day after wake", {"seen": gates.slideshow_colors(0)}, "day picture"),
                ("primary colour", {"seen": dict.fromkeys(gates.PICTURE_POINTS, gates.MAGENTA)}, "primary-color"),
                ("no frame", {"seen": None}, "never captured"),
                ("late", {"seconds": suspend.DEADLINE_SECONDS + 1}, "deadline"),
                ("not restored", {"restored": False}, "restored")):
            with self.subTest(name):
                self.assertIn(message, "; ".join(suspend.problems({**report, **change})))

    def test_the_night_slide_holds_far_past_the_capture_deadline(self):
        self.assertGreater(suspend.HOLD_SECONDS, 10 * (suspend.LEAD_SECONDS + suspend.DEADLINE_SECONDS))
        self.assertGreater(suspend.LEAD_SECONDS, suspend.ENTRY_SECONDS)


class Guest(unittest.TestCase):
    def test_the_slideshow_is_two_stills_with_one_boundary_ahead(self):
        guest = load_guest()
        self.assertEqual((guest.SUSPEND_LEAD_SECONDS, guest.SUSPEND_HOLD_SECONDS),
                         (suspend.LEAD_SECONDS, suspend.HOLD_SECONDS))
        key = "ab" * 16
        with tempfile.TemporaryDirectory() as out, mock.patch.object(guest, "RUNTIME", Path(out)):
            guest.wallpaper("start", key)
            before = int(time.time())
            show = guest.wallpaper("suspend-slideshow", key)
            root = ElementTree.parse(show["uri"].removeprefix("file://")).getroot()
            slides = [(e.tag, float(e.find("duration").text), Path(e.find("file").text).name)
                      for e in root if e.tag != "starttime"]
        self.assertEqual(slides, [("static", suspend.HOLD_SECONDS, "day.png"),
                                  ("static", suspend.HOLD_SECONDS, "night.svg")])
        self.assertEqual(show["boundary"], show["start"] + suspend.HOLD_SECONDS)
        self.assertTrue(before <= show["boundary"] - suspend.LEAD_SECONDS <= time.time())
        self.assertIsNotNone(guest.PICTURE_URI.fullmatch(show["uri"]))


class Lane(unittest.TestCase):
    def lifecycle(self):
        return next(n for n in ast.parse(LANE.read_text()).body
                    if isinstance(n, ast.FunctionDef) and n.name == "run_lifecycle")

    def test_the_gate_is_an_extra_suspend_after_the_suspend_gates_and_before_log_out(self):
        body = self.lifecycle().body
        dumps = [ast.dump(node) for node in body]
        at = next(i for i, text in enumerate(dumps) if "run_background_suspend" in text and "ImportFrom" not in text)
        for earlier in ("V-SLEEP-CLIENT-REPAINT", "V-SHELL-FAIL-CLOSED", "V-END-SESSION-USERS"):
            self.assertLess(next(i for i, text in enumerate(dumps) if earlier in text), at)
        self.assertLess(at, next(i for i, text in enumerate(dumps) if "logout_started" in text))

    def test_an_unreached_gate_is_recorded_as_failed(self):
        self.assertIn("results.setdefault(BACKGROUND_SUSPEND_GATE, (False, NotReached(", LANE.read_text())


if __name__ == "__main__":
    unittest.main()
