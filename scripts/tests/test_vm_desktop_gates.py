"""Harness logic of the installed desktop gates (V-CURSOR, V-APP-POPOVER,
V-WINDOW-BUTTONS, V-MINIMIZE-ANIMATION, V-MOTION-POLICY, V-TRAY, V-A11Y-CLIENT,
V-A11Y-RESTART, V-A11Y-FOCUS, V-NIGHT-LIGHT, V-BACKGROUND-COLORS,
V-BACKGROUND-PLACEMENT, V-BACKGROUND-SLIDESHOW, V-BACKGROUND-CLOCK-STEP,
V-CLOSE-DIALOG, V-XWAYLAND, V-MULTI-OUTPUT).

Synthetic compositor snapshots and fake guest transports only: no guest, GTK
or framebuffer qualification; the marlin-vm lane proves the gates.
"""
import ast
import contextlib
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import os
import pwd
import re
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
import zlib
from unittest import mock
from pathlib import Path
from xml.etree import ElementTree

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_app_integration as app  # noqa: E402
import vm_desktop_gates as gates  # noqa: E402

PRIMARY = {"name": "Virtual-1", "primary": True, "rect": [0, 0, 1280, 800]}
SECOND = {"name": "Virtual-2", "primary": False, "rect": [1280, 0, 1024, 768]}
BAR = {"namespace": "tuna-panel", "rect": [0, 0, 1280, 32]}


def scene(**extra):
    return {"outputs": [PRIMARY], "layers": [BAR], "windows": [], **extra}


class Geometry(unittest.TestCase):
    def test_widget_centre_is_window_origin_plus_gtk_bounds(self):
        self.assertEqual(gates.widget_point([100, 200, 560, 360], [500, 6, 34, 34]), (617, 223))
        for rect, bounds in (([100, 200, 560, 360], [600, 6, 34, 34]),   # outside the window
                             ([1200, 200, 560, 360], [500, 6, 34, 34]),  # outside the output
                             ([100, 200, 560, 360], None),
                             ([100, 200, 560, 360], [0, 0, 0, 20])):
            with self.subTest(rect=rect, bounds=bounds), self.assertRaises(gates.GateError):
                gates.widget_point(rect, bounds)

    def test_work_area_is_below_the_one_top_bar(self):
        self.assertEqual(gates.work_area(scene()), [0, 32, 1280, 768])
        for broken in (scene(layers=[]), scene(layers=[BAR, BAR]),
                       scene(layers=[{"namespace": "tuna-panel", "rect": [0, 0, 640, 32]}]),
                       scene(outputs=[{**PRIMARY, "primary": False}])):
            with self.subTest(broken=broken), self.assertRaises(gates.GateError):
                gates.work_area(broken)

    def test_fixture_window_needs_exactly_one_nonce_window(self):
        fixture = {"app_id": "org.tuna.VmGates.nabc.main"}
        one = scene(windows=[{"id": 4, "app_id": fixture["app_id"]}, {"id": 5, "app_id": "org.gnome.Nautilus"}])
        self.assertEqual(gates.fixture_window(one, fixture)["id"], 4)
        self.assertIsNone(gates.fixture_window(scene(), fixture))
        self.assertIsNone(gates.fixture_window(scene(windows=one["windows"] * 2), fixture))


class Cursor(unittest.TestCase):
    TEXT = {"kind": "named", "name": "text", "source": "client", "size": 48,
            "image": [48, 48], "logical": [48, 48], "image_theme": "Adwaita"}

    def test_client_shape(self):
        self.assertTrue(gates.cursor_shows(self.TEXT, "text"))
        self.assertFalse(gates.cursor_shows({**self.TEXT, "kind": "surface"}, "text"))
        self.assertFalse(gates.cursor_shows({**self.TEXT, "name": "default"}, "text"))
        self.assertFalse(gates.cursor_shows(None, "text"))

    def test_cursor_size_rescales_from_the_previous_size(self):
        xcursor24 = {**self.TEXT, "size": 24, "image": [24, 24], "logical": [24, 24]}
        self.assertTrue(gates.cursor_rescaled(xcursor24, self.TEXT, "text", 48))
        # Adwaita's scalable text cursor on the installed Marlin session
        # (#1153 marlin-vm): a 32 px canvas at nominal 24 draws 64 at size 48.
        svg24 = {**self.TEXT, "size": 24, "image": [32, 32], "logical": [32.0, 32.0]}
        svg48 = {**self.TEXT, "size": 48, "image": [64, 64], "logical": [64.0, 64.0]}
        self.assertTrue(gates.cursor_rescaled(svg24, svg48, "text", 48))
        cases = {"size not applied": {**svg48, "size": 24},
                 "not redrawn": {**svg48, "logical": [32.0, 32.0]},
                 "wrong scale": {**svg48, "logical": [48.0, 48.0]},
                 "other shape": {**svg48, "name": "default"},
                 "server-drawn": {**svg48, "source": "compositor"}}
        for name, after in cases.items():
            with self.subTest(name):
                self.assertFalse(gates.cursor_rescaled(svg24, after, "text", 48))
        self.assertFalse(gates.cursor_rescaled(None, svg48, "text", 48))

    def ripple(self, frames=((1, [400.0, 300.0]), (2, [400.0, 300.0])), count=4, active=False):
        samples = [{"enabled": True, "active": True, "count": 4, "frames": f, "at": at} for f, at in frames]
        return {"baseline_locate_count": 3, "samples": samples,
                "scene": {"cursor": {"locate_pointer": {"enabled": True, "count": count, "active": active}}}}

    def test_one_finished_ripple_at_the_pointer(self):
        self.assertEqual(gates.ripple_problems(self.ripple(), [400.4, 299.6]), [])
        cases = {"elsewhere": (self.ripple(frames=((1, [10.0, 10.0]), (2, [10.0, 10.0]))), [400, 300]),
                 "two ripples": (self.ripple(count=5), [400, 300]),
                 "unfinished": (self.ripple(active=True), [400, 300]),
                 "unobserved": (self.ripple(frames=()), [400, 300]),
                 "one frame": (self.ripple(frames=((1, [400.0, 300.0]),)), [400, 300]),
                 "no pointer": (self.ripple(), None)}
        for name, (watch, pointer) in cases.items():
            with self.subTest(name):
                self.assertTrue(gates.ripple_problems(watch, pointer))


class Minimize(unittest.TestCase):
    ICON = [600, 740, 48, 48]

    def watch(self, effect="minimize", samples=2, history=("started-live", "completed"), duration=400,
              in_flight=False, minimized=True, icon=None):
        entry = "minimizing" if effect == "minimize" else "restoring"
        frames = [{"window": 7, "icon": icon or self.ICON, "rect": [100 + i, 100, 300, 200],
                   "alpha": 0.9 - i * 0.3, "elapsed_ms": 40 * i, "duration_ms": duration} for i in range(samples)]
        rows = [{"window": 7, "effect": effect, "outcome": o, "at_ms": 2000 + i, "duration_ms": duration}
                for i, o in enumerate(history)]
        rows.insert(0, {"window": 7, "effect": effect, "outcome": "completed", "at_ms": 900, "duration_ms": 400})
        return {"baseline_at_ms": 1000, "samples": frames,
                "scene": {"minimized": [7] if minimized else [],
                          "window_lifecycle": {entry: frames[:1] if in_flight else [], "history": rows}}}

    def test_minimize_runs_frame_by_frame_and_finishes(self):
        self.assertEqual(gates.transition_problems(self.watch(), 7, "minimize"), [])
        cases = {"no frames": self.watch(samples=1), "never finished": self.watch(in_flight=True),
                 "not completed": self.watch(history=("started-live",)),
                 "not started": self.watch(history=("completed",)),
                 "reduced motion": self.watch(duration=0), "still shown": self.watch(minimized=False)}
        for name, watch in cases.items():
            with self.subTest(name):
                self.assertTrue(gates.transition_problems(watch, 7, "minimize"))
        # An earlier minimize of the same window (before the baseline) is not this one.
        self.assertTrue(gates.transition_problems(self.watch(history=()), 7, "minimize"))

    def test_the_session_slow_down_factor_scales_the_400_ms(self):
        # TunaOS images export GNOME_SHELL_SLOWDOWN_FACTOR=0.8; GNOME's
        # adjustAnimationTime then runs the minimize for 320 ms.
        fast = self.watch(duration=320)
        fast["scene"]["animation_slowdown"] = 0.8
        self.assertEqual(gates.transition_problems(fast, 7, "minimize"), [])
        wrong = self.watch(duration=400)
        wrong["scene"]["animation_slowdown"] = 0.8
        self.assertTrue(gates.transition_problems(wrong, 7, "minimize"))
        self.assertTrue(gates.transition_problems(self.watch(duration=320), 7, "minimize"))

    def test_restore_runs_and_ends_shown(self):
        good = self.watch("unminimize", history=("started",), minimized=False)
        self.assertEqual(gates.transition_problems(good, 7, "unminimize"), [])
        self.assertTrue(gates.transition_problems({**good, "samples": good["samples"][:1]}, 7, "unminimize"))
        self.assertTrue(gates.transition_problems(self.watch("unminimize", history=("started",)), 7, "unminimize"))

    CORNER = [0, 0, 0, 0]

    def test_one_drawn_target(self):
        self.assertEqual(gates.minimize_target(self.watch()["samples"]), self.ICON)
        mixed = self.watch()["samples"] + self.watch(icon=self.CORNER)["samples"]
        self.assertIsNone(gates.minimize_target(mixed))
        self.assertIsNone(gates.minimize_target([]))

    def test_gnome_51_leading_corner_of_the_windows_output(self):
        self.assertEqual(gates.leading_corner(PRIMARY), self.CORNER)
        self.assertEqual(gates.leading_corner(SECOND), [1280, 0, 0, 0])
        self.assertEqual(gates.window_output(scene(outputs=[PRIMARY, SECOND]), [1400, 100, 300, 200]), SECOND)
        with self.assertRaises(gates.GateError):
            gates.window_output(scene(outputs=[PRIMARY, SECOND]), [2400, 900, 300, 200])

    def test_the_published_dash_icon(self):
        published = scene(dash_icon_targets=[[3, 100, 740, 48, 48], [7] + self.ICON])
        self.assertEqual(gates.published_dash_icon(published, 7, PRIMARY), self.ICON)
        self.assertIsNone(gates.published_dash_icon(published, 9, PRIMARY))
        for rows in ([[7, 600, 40, 48, 48]], [[7, 600, 740, 0, 0]], [[7] + self.ICON, [7] + self.ICON], []):
            with self.subTest(rows):
                self.assertIsNone(gates.published_dash_icon(scene(dash_icon_targets=rows), 7, PRIMARY))

    def test_dash_hidden_goes_to_the_corner_not_the_published_icon(self):
        self.assertEqual(gates.target_problems(self.watch(icon=self.CORNER)["samples"], self.CORNER, "corner"), [])
        cases = {
            # Before #894 Tuna went to the hidden dash's icon; GNOME 51 never does on Wayland.
            "hidden dash icon": self.watch()["samples"],
            "the trailing corner": self.watch(icon=[1280, 0, 0, 0])["samples"],
            "nowhere": [],
            "two targets": self.watch(icon=self.CORNER)["samples"] + self.watch()["samples"],
        }
        for name, samples in cases.items():
            with self.subTest(name):
                self.assertTrue(gates.target_problems(samples, self.CORNER, "corner"))

    def instant(self, **scene_extra):
        watch = self.watch(samples=0, history=())
        watch["scene"].update({"overview_open": True, **scene_extra})
        return watch

    def test_overview_open_minimizes_at_once_without_a_frame(self):
        # windowManager.js 51.1 _shouldAnimate() is false while the overview is
        # open: _minimizeWindow calls completed_minimize, nothing is drawn.
        self.assertEqual(gates.instant_problems(self.instant(), 7), [])
        animated = self.watch()
        animated["scene"]["overview_open"] = True
        cases = {
            # What the gate asked for before: 400 ms toward the dash icon.
            "animated toward the dash icon": animated,
            "frames drawn": {**self.instant(), "samples": self.watch()["samples"]},
            "started": {**self.instant(), "scene": {**self.instant()["scene"], "window_lifecycle": {
                "history": [{"window": 7, "effect": "minimize", "outcome": "started-live", "at_ms": 2000}]}}},
            "still running": self.instant(window_lifecycle={"minimizing": [{"window": 7}], "history": []}),
            "overview closed": self.instant(overview_open=False),
            "still shown": self.instant(minimized=[]),
        }
        for name, watch in cases.items():
            with self.subTest(name):
                self.assertTrue(gates.instant_problems(watch, 7))
        # An earlier animated minimize of the window (before the baseline) is not this one.
        self.assertEqual(gates.instant_problems(self.instant(window_lifecycle={"history": [
            {"window": 7, "effect": "minimize", "outcome": "started-live", "at_ms": 900}]}), 7), [])


class MotionPolicy(unittest.TestCase):
    # The window's frame, and its larger shadowed buffer the animation draws.
    RECT, BUFFER = [100, 100, 300, 200], [80, 80, 340, 240]
    MOVED = [40.0, 40.0, 170.0, 120.0]

    def watch(self, level, effect="minimize", rects=(), alphas=(0.8, 0.3), outcomes=("started-live", "completed"),
              duration=320, minimized=True, **scene_extra):
        samples = [{"window": 7, "rect": rect, "alpha": alpha, "duration_ms": duration}
                   for rect, alpha in zip(rects, alphas)]
        history = [{"window": 7, "effect": effect, "outcome": outcome, "at_ms": 2000 + i, "duration_ms": duration}
                   for i, outcome in enumerate(outcomes)]
        return {"baseline_at_ms": 1000, "samples": samples,
                "scene": {**scene(windows=[{"id": 7, "rect": self.RECT, "buffer_rect": self.BUFFER}],
                                  motion_policy=level, animation_slowdown=0.8, overview_open=False,
                                  minimized=[7] if minimized else [], window_lifecycle={"history": history}),
                          **scene_extra}}

    def full(self, **change):
        return self.watch("full", **{"rects": (self.BUFFER, self.MOVED), **change})

    def reduced(self, **change):
        return self.watch("fade-only", **{"rects": ([float(n) for n in self.BUFFER], self.BUFFER), **change})

    def off(self, **change):
        return self.watch("off", **{"outcomes": (), **change})

    def refused(self, cases, check):
        for name, (watch, words) in cases.items():
            with self.subTest(name):
                self.assertIn(words, "; ".join(check(watch)))

    def test_full_motion_fades_and_moves_for_the_scaled_duration(self):
        check = lambda watch: gates.motion_minimize_problems(watch, 7, "full", self.BUFFER)
        self.assertEqual(check(self.full()), [])
        self.refused({
            "never moved": (self.full(rects=(self.BUFFER, self.BUFFER)), "never moved or scaled"),
            "wrong scaled duration": (self.full(duration=400), "not 320 ms"),
            "policy not applied": (self.full(motion_policy="fade-only"), "motion policy is 'fade-only', not 'full'"),
        }, check)

    def test_reduced_motion_fades_in_place(self):
        check = lambda watch: gates.motion_minimize_problems(watch, 7, "fade-only", self.BUFFER)
        self.assertEqual(check(self.reduced()), [])
        self.refused({
            "moves": (self.reduced(rects=(self.BUFFER, [60, 80, 340, 240])), "moved or scaled the window"),
            "scales": (self.reduced(rects=(self.BUFFER, [80, 80, 170, 120])), "moved or scaled the window"),
            "at the frame, not the buffer": (self.reduced(rects=(self.RECT, self.RECT)), "moved or scaled the window"),
            "no fade": (self.reduced(alphas=(1.0, 1.0)), "no partially faded frame"),
            "no frame": (self.reduced(rects=()), "0 in-flight"),
            "wrong scaled duration": (self.reduced(duration=400), "not 320 ms"),
            "policy not applied": (self.reduced(motion_policy="full"), "motion policy is 'full', not 'fade-only'"),
        }, check)

    def test_off_minimizes_at_once(self):
        check = lambda watch: gates.motion_minimize_problems(watch, 7, "off", self.BUFFER)
        self.assertEqual(check(self.off()), [])
        self.refused({
            "started": (self.off(outcomes=("started-live",)), "animation started with the overview closed"),
            "drawn": (self.off(rects=(self.BUFFER,)), "1 minimize frame(s) drawn"),
            "still running": (self.off(window_lifecycle={"minimizing": [{"window": 7}]}), "still running"),
            "still shown": (self.off(minimized=False), "not minimized afterwards"),
            "overview open": (self.off(overview_open=True), "the overview was not closed"),
            "policy not applied": (self.off(motion_policy="full"), "motion policy is 'full', not 'off'"),
        }, check)

    def test_reduced_motion_restores_at_once(self):
        def back(**change):
            return self.watch("fade-only", **{"effect": "unminimize", "outcomes": ("instant",),
                                              "minimized": False, **change})
        check = lambda watch: gates.instant_restore_problems(watch, 7, self.RECT)
        self.assertEqual(check(back()), [])
        self.refused({
            "started": (back(outcomes=("started",)), "restore animation started"),
            "drawn": (back(rects=(self.BUFFER,)), "1 restoring frame(s) drawn"),
            "still running": (back(window_lifecycle={"restoring": [{"window": 7}]}), "still running"),
            "still minimized": (back(minimized=True), "still minimized"),
            "elsewhere": (back(windows=[{"id": 7, "rect": [0, 0, 300, 200]}]), "not [100, 100, 300, 200]"),
            "gone": (back(windows=[]), "not [100, 100, 300, 200]"),
        }, check)
        # A restore that ran before this one's baseline is not this one.
        earlier = back(outcomes=("started",))
        earlier["baseline_at_ms"] = 2000
        self.assertEqual(check(earlier), [])


class MotionPolicyGate(unittest.TestCase):
    """The gate's own sequence on a scripted desktop that follows its input."""
    ORIGINAL = {"enable-animations": "false", "reduced-motion": "reduce"}

    def run_gate(self, out, broken=None):
        """`broken` is a policy level whose setting the desktop ignores."""
        shapes = MotionPolicy()
        fixture = {"app_id": "org.tuna.VmGates.nk.main"}
        desk = {"level": "off", "minimized": False}
        settings, watches, records = [], [], {}

        def value():
            window = {"id": 7, "app_id": fixture["app_id"], "rect": shapes.RECT, "buffer_rect": shapes.BUFFER}
            return {"fixtures": {"main": fixture},
                    "scene": scene(windows=[window], focused=None if desk["minimized"] else 7, stacking=[7],
                                   motion_policy=desk["level"], overview_open=False,
                                   minimized=[7] if desk["minimized"] else [], window_lifecycle={})}

        def on_keys(names):
            desk["minimized"] = names == ("meta_l", "h")

        def motion(action, *args):
            if action == "get":
                return dict(self.ORIGINAL)
            settings.append(args)
            level = {("true", "no-preference"): "full", ("true", "reduce"): "fade-only"}.get(args, "off")
            if level != broken:
                desk["level"] = level
            return dict(zip(("enable-animations", "reduced-motion"), args))

        def watched(effect, target, act, seconds=6, request=None):
            act()
            watches.append((effect, desk["level"], seconds))
            if effect == "unminimize":
                return shapes.watch(desk["level"], effect=effect, outcomes=("instant",), minimized=False)
            return {"full": shapes.full, "fade-only": shapes.reduced, "off": shapes.off}[desk["level"]]()
        g = gates.Gates(FakeQmp(on_keys), FakeAgent({"gates-state": lambda *_: value(), "gates-motion": motion}),
                        out, lambda name, ok, detail: records.__setitem__(name, (ok, detail)), read_ppm=None)
        g.watched = watched
        clock = iter(range(0, 100000, 4))  # a wait that never succeeds ends at once
        with mock.patch.object(gates.time, "monotonic", side_effect=lambda: next(clock)), \
                mock.patch.object(gates.time, "sleep"):
            g.gate("V-MOTION-POLICY", g.motion)
        return records["V-MOTION-POLICY"], settings, watches, desk

    def test_full_reduced_off_and_full_again_in_one_session(self):
        with tempfile.TemporaryDirectory() as out:
            (ok, detail), settings, watches, desk = self.run_gate(out)
            self.assertTrue(ok, detail)
            saved = {path.name for path in Path(out, "desktop-gates").glob("motion-*.json")}
        self.assertEqual(settings, [("true", "no-preference"), ("true", "reduce"), ("false", "no-preference"),
                                    ("true", "no-preference"), ("false", "reduce")])
        self.assertEqual([w[:2] for w in watches],
                         [("minimize", "full"), ("minimize", "fade-only"), ("unminimize", "fade-only"),
                          ("minimize", "off"), ("minimize", "full")])
        # Nothing animates in these two, so they only end at their timeout.
        self.assertTrue(all(watches[i][2] <= 3 for i in (2, 3)))
        self.assertEqual(saved, {"motion-full.json", "motion-reduced.json", "motion-reduced-restore.json",
                                 "motion-off.json", "motion-full-again.json"})
        self.assertFalse(desk["minimized"])

    def test_a_failed_step_still_restores_both_settings_and_the_window(self):
        for broken, message in (("full", "never reached 'full'"), ("fade-only", "never reached 'fade-only'")):
            with self.subTest(broken), tempfile.TemporaryDirectory() as out:
                (ok, detail), settings, _, desk = self.run_gate(out, broken=broken)
                self.assertFalse(ok)
                self.assertIn(message, detail)
                self.assertEqual(settings[-1], ("false", "reduce"))
                self.assertFalse(desk["minimized"])
        # A check that fails with the window minimized.
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(gates, "motion_minimize_problems", return_value=["it moved"]):
            (ok, detail), settings, _, desk = self.run_gate(out)
            self.assertFalse(ok)
            self.assertIn("it moved", detail)
            self.assertEqual(settings[-1], ("false", "reduce"))
            self.assertFalse(desk["minimized"])

    def test_the_gate_runs_after_the_minimize_gate_and_the_guest_serves_it(self):
        self.assertEqual(gates.GATES.index("V-MOTION-POLICY"), gates.GATES.index("V-MINIMIZE-ANIMATION") + 1)
        order = []
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(gates.Gates, "gate", lambda self, name, *_: order.append(name)), \
                mock.patch.object(gates.Gates, "buttons", lambda self: ([0, 0, 1, 1], [0, 0, 1, 1])), \
                mock.patch.object(gates.Gates, "settle", lambda self: None), \
                mock.patch.object(gates.Gates, "close", lambda self: order.append("close")):
            agent = FakeAgent({"gates-settings": {"cursor-size": "24", "locate-pointer": "false"},
                               "gates-stop": {"confirmed": True}})
            gates.run(None, agent, out, lambda *a: None, read_ppm=None)
        at = order.index("V-MINIMIZE-ANIMATION")
        self.assertEqual(order[at:at + 3], ["V-MINIMIZE-ANIMATION", "V-MOTION-POLICY", "close"])
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-motion"', source)


class GuestMotionSettings(unittest.TestCase):
    """The guest helper against the text gsettings really prints."""
    def run_helper(self, *args):
        stored = {"enable-animations": "true", "reduced-motion": "'no-preference'"}
        writes = []

        def call_user(*command, timeout=15):
            verb, schema, key = command[1:4]
            self.assertEqual(schema, {"enable-animations": "org.gnome.desktop.interface",
                                      "reduced-motion": "org.gnome.desktop.a11y.interface"}[key])
            if verb == "get":
                return stored[key]
            writes.append((key, command[4]))
            stored[key] = command[4] if key == "enable-animations" else f"'{command[4]}'"
            return ""
        scope = guest_scope("motion_settings")
        scope["call_user"] = call_user
        self.writes = writes
        return scope["motion_settings"](*args)

    def test_get_and_set_return_plain_values(self):
        self.assertEqual(self.run_helper("get"), {"enable-animations": "true", "reduced-motion": "no-preference"})
        self.assertEqual(self.writes, [])
        self.assertEqual(self.run_helper("set", "false", "reduce"),
                         {"enable-animations": "false", "reduced-motion": "reduce"})
        self.assertEqual(self.writes, [("enable-animations", "false"), ("reduced-motion", "reduce")])

    def test_bad_values_are_refused_before_any_write(self):
        for args in (("set",), ("set", "true"), ("set", "1", "reduce"), ("set", "true", "'reduce'"),
                     ("set", "true", "none"), ("get", "true", "reduce"), ("reset",)):
            with self.subTest(args), self.assertRaises(ValueError):
                self.run_helper(*args)
            self.assertEqual(self.writes, [])


class FakeQmp:
    def __init__(self, on_keys):
        self.on_keys, self.pressed = on_keys, []

    def keys(self, *names):
        self.pressed.append(names)
        self.on_keys(names)


class Settle(unittest.TestCase):
    MAIN = {"app_id": "org.tuna.VmGates.nk.main"}
    BYSTANDER = {"app_id": "org.tuna.VmGates.nk.bystander"}

    def desktop(self, overview, minimized):
        windows = [{"id": 11, "app_id": self.MAIN["app_id"]}, {"id": 10, "app_id": self.BYSTANDER["app_id"]}]
        return {"fixtures": {"main": self.MAIN, "bystander": self.BYSTANDER},
                "scene": scene(windows=windows, overview_open=overview, minimized=minimized)}

    def gates_on(self, desktop, out):
        """Gates whose guest state follows the keys the fake QMP receives."""
        state = {"value": desktop}

        def on_keys(names):
            scene_ = state["value"]["scene"]
            if names == ("esc",):
                state["value"] = self.desktop(False, scene_["minimized"])
            elif names == ("alt", "tab"):
                state["value"] = self.desktop(scene_["overview_open"], scene_["minimized"][1:])
        agent = FakeAgent({"gates-state": lambda *_: state["value"]})
        g = gates.Gates(FakeQmp(on_keys), agent, out, lambda *a: None, read_ppm=None)
        return g, state

    def test_a_failed_gate_leaves_the_overview_closed_and_the_window_restored(self):
        with tempfile.TemporaryDirectory() as out:
            g, state = self.gates_on(self.desktop(True, [11]), out)
            records = {}
            g.record = lambda name, ok, detail: records.__setitem__(name, ok)

            def stops_mid_overview():
                raise gates.GateError("no minimize started")
            self.assertFalse(g.gate("V-MINIMIZE-ANIMATION", stops_mid_overview))
            self.assertEqual(records, {"V-MINIMIZE-ANIMATION": False})
            self.assertEqual(g.qmp.pressed, [("esc",), ("alt", "tab")])
            self.assertFalse(state["value"]["scene"]["overview_open"])
            self.assertEqual(state["value"]["scene"]["minimized"], [])

    def test_a_settled_desktop_gets_no_input(self):
        with tempfile.TemporaryDirectory() as out:
            g, _ = self.gates_on(self.desktop(False, []), out)
            self.assertTrue(g.gate("V-CURSOR", lambda: "ok"))
            self.assertEqual(g.qmp.pressed, [])

    def test_settle_never_raises_and_logs_what_it_could_not_do(self):
        with tempfile.TemporaryDirectory() as out:
            g = gates.Gates(FakeQmp(lambda names: None), FakeAgent({"gates-state": {"gates_error": "gone"}}),
                            out, lambda *a: None, read_ppm=None)
            g.settle()
            self.assertEqual(g.log[-1]["action"], "settle")
            self.assertIn("gone", g.log[-1]["error"])


class Pixels(unittest.TestCase):
    def test_changed_pixels_counts_only_the_region(self):
        width, height = 8, 4
        left = (width, height, bytes(width * height * 3))
        changed = bytearray(left[2])
        for x, y in ((1, 1), (2, 1), (7, 3)):
            changed[(y * width + x) * 3] = 200
        right = (width, height, bytes(changed))
        self.assertEqual(gates.changed_pixels(left, right, [0, 0, 4, 2]), 2)
        self.assertEqual(gates.changed_pixels(left, right, [0, 0, 8, 4]), 3)
        self.assertEqual(gates.clip([-10, 790, 100, 100]), [0, 790, 90, 10])
        with self.assertRaises(gates.GateError):
            gates.changed_pixels(left, (4, 4, bytes(48)), [0, 0, 1, 1])

    def test_installed_night_light_pixels_match_gnome_reference_for_window_and_cursor(self):
        width, height = 12, 6
        neutral_pixels = bytearray(bytes((204, 102, 51)) * width * height)
        regions = [
            {"name": "fixture-window", "kind": "window", "rect": [1, 1, 3, 3],
             "baseline": [204, 102, 51]},
            {"name": "rendered-cursor", "kind": "cursor", "rect": [7, 1, 2, 2],
             "background": [204, 102, 51]},
        ]
        reference_colors = {
            bytes((204, 102, 51)): bytes((204, 69, 18)),
            bytes((224, 27, 36)): bytes((224, 18, 13)),
        }
        for y in range(1, 3):
            for x in range(7, 9):
                offset = (y * width + x) * 3
                neutral_pixels[offset:offset + 3] = bytes((224, 27, 36))
        neutral = (width, height, bytes(neutral_pixels))
        warm_pixels = bytearray(neutral[2])
        for region in regions:
            x, y, w, h = region["rect"]
            for row in range(y, y + h):
                for column in range(x, x + w):
                    offset = (row * width + column) * 3
                    source = neutral_pixels[offset:offset + 3]
                    warm_pixels[offset:offset + 3] = reference_colors[bytes(source)]
        warm = (width, height, bytes(warm_pixels))
        self.assertEqual(gates.night_light_pixel_problems(neutral, warm, regions), [])

        wrong_cursor = bytearray(warm[2])
        wrong_cursor[(1 * width + 7) * 3:(1 * width + 7) * 3 + 3] = bytes((224, 27, 36))
        wrong = (width, height, bytes(wrong_cursor))
        self.assertTrue(gates.night_light_pixel_problems(neutral, wrong, regions))
        self.assertTrue(gates.night_light_pixel_problems(neutral, warm, regions[:1]))

        no_cursor = (width, height, bytes((204, 102, 51)) * width * height)
        no_cursor_warm = (width, height, bytes((204, 69, 18)) * (width * height))
        self.assertIn("no visible cursor pixels",
                      gates.night_light_pixel_problems(no_cursor, no_cursor_warm, regions)[0])

    def test_installed_night_light_gate_is_emitted_and_served_by_the_guest(self):
        self.assertIn("V-NIGHT-LIGHT", gates.GATES)
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-night-light"', source)


class NightLightCleanup(unittest.TestCase):
    def test_enabled_but_inactive_night_light_restores_its_live_state(self):
        original = {"enabled": True, "temperature": 2700, "active": False,
                    "current_temperature": 6500}
        fixture = {"fixture": {"app_id": "org.tuna.VmGates.nl.main"}}
        value = {"scene": scene(windows=[{"app_id": fixture["fixture"]["app_id"], "rect": [0, 0, 100, 100]}])}
        with tempfile.TemporaryDirectory() as out:
            gate = gates.Gates(None, None, out, lambda *args: None, read_ppm=None)
            gate.guest = mock.Mock(side_effect=lambda action, *args, **kwargs:
                                   original if action == "gates-night-light" and args == ("get",)
                                   else fixture if action == "gates-start" else {})
            gate.state = mock.Mock(return_value={"scene": {"pointer_position": [82, 50]}})
            gate.wait_night_light = mock.Mock(side_effect=[value, {}, {}, {}])
            # The cursor is not drawn until the renderer tints it.
            blank = (100, 100, bytes((204, 102, 51)) * 100 * 100)
            drawn = (100, 100, bytes(100 * 100 * 3))
            gate.frame = mock.Mock(side_effect=[blank, drawn, drawn])
            gate.move = mock.Mock()
            gate.save = mock.Mock()
            with mock.patch.object(gates, "night_light_pixel_problems", return_value=[]) as pixel_check:
                gate.night_light()

        self.assertEqual(gate.wait_night_light.call_args_list,
                         [mock.call(False, 6500), mock.call(True, 6495), mock.call(True, 2700),
                          mock.call(False, 6500)])
        self.assertIn(mock.call("gates-night-light", "set", "true", "2700"), gate.guest.call_args_list)
        self.assertIs(pixel_check.call_args.args[0], drawn)
        regions = pixel_check.call_args.args[2]
        self.assertEqual({region["kind"] for region in regions}, {"window", "cursor"})
        self.assertEqual(gate.move.call_args_list, [mock.call(82, 50), mock.call(1200, 780)])


class GuestNightLightSettings(unittest.TestCase):
    """The guest helper against the text gsettings and gdbus really print."""
    def run_helper(self, *args):
        calls = []

        def call_user(*command, timeout=15):
            calls.append(command)
            if command[:2] == ("gsettings", "get"):
                return {"night-light-enabled": "true", "night-light-temperature": "uint32 2700"}[command[-1]]
            if command[-1] == "Temperature":
                return "(<uint32 6500>,)"
            if command[-1] == "NightLightActive":
                return "(<false>,)"
            return "()" if command[0] == "gdbus" else ""
        scope = guest_scope("night_light_settings")
        scope.update(call_user=call_user, re=re)
        return scope["night_light_settings"](*args), calls

    def test_typed_gsettings_temperature_is_parsed_by_every_action(self):
        for args in (("get",), ("set", "true", "2700"), ("preview",)):
            with self.subTest(args=args):
                value, _ = self.run_helper(*args)
                self.assertEqual(value, {"enabled": True, "temperature": 2700, "active": False,
                                         "current_temperature": 6500})

    def test_preview_ends_well_inside_the_30_second_cleanup_wait(self):
        _, calls = self.run_helper("preview")
        duration = next(int(c[-1]) for c in calls if c[-2].endswith(".NightLightPreview"))
        # Up to 5 s easing in, then a frame; 5 s easing out after expiry.
        self.assertGreaterEqual(duration, 15)
        self.assertLessEqual(duration + 5, 25)


PICTURE = {"upper-left": (90, 120, 60), "bottom-left": (30, 40, 50), "bottom-right": (200, 180, 20)}
RED, BLUE, YELLOW = (255, 0, 0), (0, 0, 255), (255, 255, 0)
MAGENTA = (255, 0, 255)


class BackgroundPixels(unittest.TestCase):
    def test_near_and_far_colours(self):
        corners = dict.fromkeys(gates.CORNERS, RED)
        self.assertEqual(gates.background_problems(dict.fromkeys(gates.CORNERS, (230, 0, 25)), corners, 40), [])
        self.assertEqual(len(gates.background_problems(dict.fromkeys(gates.CORNERS, (200, 0, 25)), corners, 40)), 3)
        # Colours that show over an opaque picture.
        self.assertEqual(gates.background_problems(PICTURE, PICTURE, 6), [])
        self.assertEqual(len(gates.background_problems(dict.fromkeys(gates.CORNERS, (255, 0, 255)), PICTURE, 6)), 3)

    def test_a_gradient_on_the_wrong_axis_fails(self):
        across = {"upper-left": RED, "bottom-left": RED, "bottom-right": BLUE}
        down = {"upper-left": RED, "bottom-left": BLUE, "bottom-right": BLUE}
        for want, wrong in ((across, down), (down, across)):
            self.assertEqual(gates.background_problems(want, want, 40), [])
            problems = gates.background_problems(wrong, want, 40)
            self.assertEqual(len(problems), 1)
            self.assertIn("bottom-left", problems[0])

    def test_sample_points_are_clear_of_everything_drawn(self):
        dash = {"namespace": "tuna-shell-dash", "rect": [0, 700, 1280, 100]}
        window = {"id": 1, "workspace": 2, "rect": [0, 32, 1280, 768]}
        clean = scene(active_workspace=1, pointer_position=[1200, 780], windows=[window])
        points = gates.corner_points(clean)
        self.assertEqual(set(points), set(gates.CORNERS))
        x, y = points["bottom-right"]
        self.assertGreater(abs(x - 1200), 40)
        self.assertGreaterEqual(points["upper-left"][1], 40)
        # Each stays within a tenth of the output of its gradient's end.
        self.assertTrue(points["upper-left"][0] < 128 and points["upper-left"][1] < 112 and x > 1152 and y > 720)
        for broken in ({"active_workspace": 2}, {"layers": [BAR, dash]}):
            with self.subTest(broken=broken), self.assertRaisesRegex(gates.GateError, "clear"):
                gates.corner_points({**clean, **broken})
        # A transparent layer over the whole output hides nothing.
        whole = {"namespace": "tuna-osd", "rect": [0, 0, 1280, 800]}
        self.assertEqual(gates.corner_points({**clean, "layers": [BAR, whole]}), points)


class BackgroundDesktop:
    """The guest, its input and its framebuffer for V-BACKGROUND-COLORS."""
    ORIGINAL = {"picture-uri": "file:///usr/share/backgrounds/day.jxl",
                "picture-uri-dark": "file:///usr/share/backgrounds/night.jxl", "picture-options": "zoom",
                "primary-color": "#023c88", "secondary-color": "#5789ca", "color-shading-type": "solid",
                "accent-color": "blue"}

    def __init__(self, quirk=None):
        self.quirk, self.settings, self.workspace, self.sets = quirk, dict(self.ORIGINAL), 0, []
        self.reds = 0

    def run(self, action, *args, timeout=30):
        if action == "gates-appearance":
            if args[0] == "set":
                key, value = args[1:]
                self.sets.append((key, value))
                if self.quirk == "set-fails" and value == "vertical":
                    return {"gates_error": "RuntimeError: no gsettings"}
                if self.quirk == "restore-fails" and value == "#023c88":
                    return {"gates_error": "RuntimeError: no restore"}
                self.settings[key] = value
            return dict(self.settings)
        assert action == "gates-state", action
        return {"fixtures": {}, "scene": scene(
            active_workspace=self.workspace, pointer_position=[1200, 780], overview_open=False,
            windows=[{"id": 1, "workspace": 0, "rect": [0, 32, 1280, 768]}])}

    def keys(self, *names):
        self.workspace += {("meta_l", "pgdn"): 1, ("meta_l", "pgup"): -1}[names]

    def frame(self, path):
        Path(path).write_bytes(b"")

    def cmd(self, name, **args):
        Path(args["filename"]).write_bytes(b"")

    def read_ppm(self, _path):
        def rgb(key):
            value = self.settings[key]
            return tuple(int(value[i:i + 2], 16) for i in (1, 3, 5))
        first, second, shading = rgb("primary-color"), rgb("secondary-color"), self.settings["color-shading-type"]
        if self.quirk == "crossfade" and first == RED and self.settings["picture-options"] == "none":
            self.reds += 1
            first = (217, 2, 6) if self.reds == 1 else first
        if self.quirk == "stuck-primary" and first == YELLOW:
            first = RED
        if self.settings["picture-options"] != "none":
            over = self.quirk == "over-picture" and self.settings["primary-color"] != self.ORIGINAL["primary-color"]
            late = self.quirk == "picture-lost" and len(self.sets) > 10
            colour = first if over else (9, 9, 9) if late else (90, 120, 60)
            return gates.WIDTH, gates.HEIGHT, bytes(colour) * (gates.WIDTH * gates.HEIGHT)
        if self.quirk == "secondary-in-solid" and shading == "solid":
            first = tuple((a + b) // 2 for a, b in zip(first, second)) if second == (0, 255, 0) else first
        if self.quirk == "wrong-axis":
            shading = {"horizontal": "vertical", "vertical": "horizontal"}.get(shading, shading)

        def blend(at, length):
            return bytes(round(a + (b - a) * at / (length - 1)) for a, b in zip(first, second))
        if shading == "horizontal":
            data = b"".join(blend(x, gates.WIDTH) for x in range(gates.WIDTH)) * gates.HEIGHT
        elif shading == "vertical":
            data = b"".join(blend(y, gates.HEIGHT) * gates.WIDTH for y in range(gates.HEIGHT))
        else:
            data = bytes(first) * (gates.WIDTH * gates.HEIGHT)
        return gates.WIDTH, gates.HEIGHT, data


class BackgroundColorsGate(unittest.TestCase):
    def run_gate(self, quirk=None):
        desktop, records, now = BackgroundDesktop(quirk), {}, [0.0]

        def sleep(seconds):
            now[0] += seconds

        def monotonic():
            now[0] += 0.01
            return now[0]
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", sleep), \
                mock.patch("time.monotonic", monotonic):
            live = gates.Gates(desktop, desktop, out, lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                               desktop.read_ppm)
            live.gate("V-BACKGROUND-COLORS", live.background_colors)
            self.assertTrue(Path(out, "desktop-gates", "background-colors.json").exists())
        return desktop, *records["V-BACKGROUND-COLORS"]

    def test_the_gate_passes_and_leaves_the_guest_as_it_was(self):
        desktop, ok, detail = self.run_gate()
        self.assertTrue(ok, detail)
        self.assertEqual(desktop.settings, desktop.ORIGINAL)
        self.assertEqual(desktop.workspace, 0)
        self.assertNotIn("accent-color", [key for key, _ in desktop.sets])

    def test_a_first_frame_late_in_the_crossfade_is_not_the_solid_colour(self):
        """Run 52944432753: the finished red was taken for a changed one."""
        _, ok, detail = self.run_gate("crossfade")
        self.assertTrue(ok, detail)

    def test_each_fault_fails_and_the_originals_still_come_back(self):
        for quirk, message in (("over-picture", "opaque picture"), ("secondary-in-solid", "secondary-color changed"),
                               ("stuck-primary", "yellow"), ("wrong-axis", "horizontal"),
                               ("set-fails", "no gsettings"), ("picture-lost", "restoring")):
            with self.subTest(quirk):
                desktop, ok, detail = self.run_gate(quirk)
                self.assertFalse(ok)
                self.assertIn(message, detail)
                self.assertEqual(desktop.settings, desktop.ORIGINAL)
                self.assertEqual(desktop.workspace, 0)

    def test_one_failed_restore_fails_the_gate_and_does_not_stop_the_others(self):
        desktop, ok, detail = self.run_gate("restore-fails")
        self.assertFalse(ok)
        self.assertIn("no restore", detail)
        self.assertEqual({key for key, value in desktop.settings.items() if value != desktop.ORIGINAL[key]},
                         {"primary-color"})
        self.assertEqual(desktop.workspace, 0)

    def test_the_gate_runs_before_the_last_one(self):
        self.assertEqual(gates.GATES.index("V-BACKGROUND-COLORS"), gates.GATES.index("V-NIGHT-LIGHT") + 1)
        self.assertIn('gates.gate("V-BACKGROUND-COLORS", gates.background_colors)',
                      Path(gates.__file__).read_text())


class GuestAppearance(unittest.TestCase):
    def setUp(self):
        self.guest = load_guest()
        self.store = {"picture-uri": "file:///it's/day.jxl", "picture-uri-dark": "", "picture-options": "zoom",
                      "primary-color": "rgb(2,60,136)", "secondary-color": "#5789ca", "color-shading-type": "solid",
                      "accent-color": "blue", "color-scheme": "default"}
        self.writes = []
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.guest.APPEARANCE_SAVED = Path(directory.name, "appearance.json")

        def call_user(*command, timeout=15):
            self.assertEqual(command[0], "gsettings")
            verb, schema, key = command[1:4]
            self.assertEqual(schema, "org.gnome.desktop.interface" if key in ("accent-color", "color-scheme")
                             else "org.gnome.desktop.background")
            if verb == "set":
                self.writes.append(key)
                self.store[key] = ast.literal_eval(command[4])
                return ""
            # GVariant text: single quotes, or double quotes around a single one.
            value = self.store[key]
            return f'"{value}"' if "'" in value else f"'{value}'"
        self.guest.call_user = call_user

    def test_get_returns_plain_values_and_they_can_be_restored_exactly(self):
        original = self.guest.appearance("get")
        self.assertEqual(original, self.store)
        for key, value in (("primary-color", "#ff0000"), ("picture-options", "none"), ("accent-color", "red"),
                           ("color-shading-type", "vertical"), ("color-scheme", "prefer-dark"),
                           ("picture-uri-dark", "file:///usr/share/backgrounds/gnome/adwaita-d.jxl")):
            self.assertEqual(self.guest.appearance("set", key, value), {key: value})
        self.guest.appearance("get")  # a later get keeps the first originals restorable
        for key, value in original.items():
            self.guest.appearance("set", key, value)
        self.assertEqual(self.store, original)

    def test_bad_keys_and_values_are_refused_before_any_write(self):
        self.guest.appearance("get")
        for args in (("set", "color-scheme", "dark"), ("set", "picture-options", "tiled"),
                     ("set", "picture-uri", "file:///usr/share/backgrounds/../../../etc/passwd"),
                     ("set", "picture-uri", "file:///usr/share/backgrounds/gnome/a.jxl\n"),
                     ("set", "color-shading-type", "diagonal"), ("set", "accent-color", "#ff0000"),
                     ("set", "primary-color", "red"), ("set", "primary-color", "#ff00001"),
                     ("set", "primary-color", "#ff0000\n"), ("set", "picture-uri", "file:///etc/passwd"),
                     ("set", "primary-color"), ("set",), ("get", "accent-color"), ("reset",)):
            with self.subTest(args=args), self.assertRaises(ValueError):
                self.guest.appearance(*args)
        self.assertEqual(self.writes, [])

    def test_the_probe_serves_the_action(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('elif action == "gates-appearance":', source)


class PictureDesktop(BackgroundDesktop):
    """The guest for V-BACKGROUND-PLACEMENT and V-BACKGROUND-SLIDESHOW: it
    places the fixture's pictures and plays its slideshow on a fake clock."""
    START = 1000

    def __init__(self, now, quirk=None):
        super().__init__(quirk)
        self.now, self.files = now, None

    def clock(self):
        return self.START + self.now[0]

    def run(self, action, *args, timeout=30):
        if action != "gates-wallpaper":
            return super().run(action, *args, timeout=timeout)
        operation, _key = args
        if operation == "start":
            self.files = {name: f"file:///run/fixture/{name}" for name in ("day.png", "night.svg", "cut.xml")}
            return {"uris": self.files}
        if operation == "slideshow":
            self.start = int(self.clock())
            return {"uri": "file:///run/fixture/slideshow.xml", "start": self.start}
        if operation == "clock":
            return {"now": self.clock()}
        assert operation == "stop", operation
        self.files = None
        return {"removed": True}

    def share(self):
        """How much of night.svg the slideshow shows (GnomeBG's timeline)."""
        phase = (self.clock() - self.start) % 70
        if self.quirk == "frozen":
            return 0
        if self.quirk == "late":
            phase = (phase - 12) % 70
        if self.quirk == "no-blend":
            return 0 if phase < 25 or phase >= 60 else 1
        if self.quirk == "stops":
            phase = min(phase, 40)
        return 0 if phase < 15 else (phase - 15) / 20 if phase < 35 else 1 if phase < 50 else 1 - (phase - 50) / 20

    def read_ppm(self, _path):
        uri, placement = self.settings["picture-uri"], self.settings["picture-options"]
        width, height = gates.WIDTH, gates.HEIGHT
        name = uri.rsplit("/", 1)[1]
        if not uri.startswith("file:///run/fixture/"):
            return width, height, bytes((90, 120, 60)) * (width * height)
        if self.quirk == "always-zoom":
            placement = "zoom"
        blank = name == "cut.xml" and self.quirk != "cut-keeps" or name == "night.svg" and self.quirk == "no-svg"
        data = bytearray(bytes(MAGENTA) * (width * height))
        for x, y in gates.PICTURE_POINTS.values():
            spot = None if blank else self.placed(placement, x, y)
            if spot is None:
                continue
            day, night = (gates.picture_color(which, *spot) for which in ("day.png", "night.svg"))
            share = self.share() if name == "slideshow.xml" else float(name == "night.svg")
            offset = (y * width + x) * 3
            data[offset:offset + 3] = bytes(round(a + (b - a) * share) for a, b in zip(day, night))
        return width, height, bytes(data)

    @staticmethod
    def placed(placement, x, y):
        """The 320 px picture's column and row at a point of 1280x800, as
        Mutter's meta-background.c get_texture_area places it."""
        left, top, wide, high = {"centered": (480, 240, 320, 320), "wallpaper": (480, 240, 320, 320),
                                 "scaled": (240, 0, 800, 800), "zoom": (0, -240, 1280, 1280),
                                 "stretched": (0, 0, 1280, 800), "spanned": (0, 0, 1280, 800)}[placement]
        column, row = (x - left) * 320 / wide, (y - top) * 320 / high
        if placement == "wallpaper":
            return column % 320, row % 320
        return (column, row) if 0 <= column < 320 and 0 <= row < 320 else None


class BackgroundPictureGates(unittest.TestCase):
    def run_gate(self, name, quirk=None):
        now, records = [0.0], {}
        desktop = PictureDesktop(now, quirk)

        def sleep(seconds):
            now[0] += seconds

        def monotonic():
            now[0] += 0.2
            return now[0]
        body, saved = {"V-BACKGROUND-PLACEMENT": ("background_placement", "background-placement.json"),
                       "V-BACKGROUND-SLIDESHOW": ("background_slideshow", "background-slideshow.json")}[name]
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", sleep), \
                mock.patch("time.monotonic", monotonic):
            live = gates.Gates(desktop, desktop, out, lambda gate, ok, detail: records.__setitem__(gate, (ok, detail)),
                               desktop.read_ppm)
            live.gate(name, getattr(live, body))
            self.assertTrue(Path(out, "desktop-gates", saved).exists())
        # Pass or fail, the guest is as it was.
        self.assertEqual(desktop.settings, desktop.ORIGINAL)
        self.assertEqual(desktop.workspace, 0)
        self.assertIsNone(desktop.files)
        return desktop, *records[name]

    def test_every_placement_is_told_from_the_others_by_its_pixels(self):
        seen = {}
        for placement, parts in gates.PLACEMENT_PARTS.items():
            for (point, (x, y)), part in zip(gates.PICTURE_POINTS.items(), parts, strict=True):
                spot = PictureDesktop.placed(placement, x, y)
                want = gates.part_color("day.png", part)
                self.assertEqual(MAGENTA if spot is None else gates.picture_color("day.png", *spot), want,
                                 (placement, point))
            seen.setdefault(parts, []).append(placement)
        # On one output spanned covers the same rectangle as stretched.
        self.assertEqual(sorted(seen.values()), [["centered"], ["scaled"], ["stretched", "spanned"], ["wallpaper"],
                                                 ["zoom"]])

    def test_the_placement_gate_passes_and_sets_every_placement(self):
        desktop, ok, detail = self.run_gate("V-BACKGROUND-PLACEMENT")
        self.assertTrue(ok, detail)
        used = {value for key, value in desktop.sets if key == "picture-options"}
        self.assertEqual(used, {"wallpaper", "centered", "scaled", "stretched", "zoom", "spanned"})

    def test_the_placement_gate_fails_on_each_fault(self):
        for quirk, message in (("always-zoom", "centered"), ("no-svg", "night.svg")):
            with self.subTest(quirk):
                _, ok, detail = self.run_gate("V-BACKGROUND-PLACEMENT", quirk)
                self.assertFalse(ok)
                self.assertIn(message, detail)

    def test_the_slideshow_gate_passes_over_a_whole_cycle(self):
        desktop, ok, detail = self.run_gate("V-BACKGROUND-SLIDESHOW")
        self.assertTrue(ok, detail)
        self.assertGreater(desktop.now[0], 70)

    def test_the_slideshow_gate_fails_on_each_fault(self):
        for quirk, message in (("frozen", "clock"), ("late", "clock"), ("no-blend", "clock"), ("stops", "clock"),
                               ("cut-keeps", "malformed")):
            with self.subTest(quirk):
                _, ok, detail = self.run_gate("V-BACKGROUND-SLIDESHOW", quirk)
                self.assertFalse(ok)
                self.assertIn(message, detail)

    def test_the_gates_run_after_the_colours(self):
        at = gates.GATES.index("V-BACKGROUND-COLORS")
        self.assertEqual(gates.GATES[at + 1:at + 3], ("V-BACKGROUND-PLACEMENT", "V-BACKGROUND-SLIDESHOW"))
        source = Path(gates.__file__).read_text()
        for name, body in (("V-BACKGROUND-PLACEMENT", "background_placement"),
                           ("V-BACKGROUND-SLIDESHOW", "background_slideshow")):
            self.assertIn(f'gates.gate("{name}", gates.{body})', source)


class GuestWallpaper(unittest.TestCase):
    KEY = "ab" * 16

    def setUp(self):
        self.guest = load_guest()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.guest.RUNTIME = Path(directory.name)

    def test_the_files_hold_the_pictures_the_lane_expects(self):
        uris = self.guest.wallpaper("start", self.KEY)["uris"]
        self.assertEqual(set(uris), {"day.png", "night.svg", "cut.xml"})
        path = {name: Path(uri.removeprefix("file://")) for name, uri in uris.items()}
        size = gates.PICTURE_SIZE
        data = path["day.png"].read_bytes()
        self.assertEqual(struct.unpack(">II", data[16:24]), (size, size))
        length = struct.unpack(">I", data[33:37])[0]
        self.assertEqual(data[37:41], b"IDAT")
        rows = zlib.decompress(data[41:41 + length])
        for y in range(size):
            self.assertEqual(rows[y * (size * 3 + 1)], 0)
            for x in range(0, size, 5):
                at = y * (size * 3 + 1) + 1 + x * 3
                self.assertEqual(tuple(rows[at:at + 3]), gates.picture_color("day.png", x, y))
        svg = ElementTree.fromstring(path["night.svg"].read_text())
        self.assertEqual((svg.get("width"), svg.get("height")), (str(size), str(size)))
        for x in range(2, size, 5):
            for y in range(2, size, 5):
                top = [r for r in svg if int(r.get("x")) <= x < int(r.get("x")) + int(r.get("width"))
                       and int(r.get("y")) <= y < int(r.get("y")) + int(r.get("height"))][-1].get("fill")
                self.assertEqual(tuple(bytes.fromhex(top[1:])), gates.picture_color("night.svg", x, y))
        with self.assertRaises(ElementTree.ParseError):
            ElementTree.fromstring(path["cut.xml"].read_text())
        self.assertEqual(self.guest.wallpaper("stop", self.KEY), {"removed": True})
        self.assertEqual(self.guest.wallpaper("stop", self.KEY), {"removed": False})
        self.assertEqual(list(self.guest.RUNTIME.iterdir()), [])

    def test_the_slideshow_starts_now_with_the_lanes_durations(self):
        self.guest.wallpaper("start", self.KEY)
        before = int(time.time())
        show = self.guest.wallpaper("slideshow", self.KEY)
        self.assertTrue(before <= show["start"] <= self.guest.wallpaper("clock", self.KEY)["now"])
        root = ElementTree.parse(show["uri"].removeprefix("file://")).getroot()
        fields = [int(root.find(f"starttime/{name}").text)
                  for name in ("year", "month", "day", "hour", "minute", "second")]
        self.assertEqual(time.mktime((*fields, 0, 0, -1)), show["start"])
        slides = [(e.tag, float(e.find("duration").text)) for e in root if e.tag != "starttime"]
        self.assertEqual(slides, [("static", gates.STATIC_SECONDS), ("transition", gates.BLEND_SECONDS)] * 2)
        self.assertEqual([e.get("type") for e in root.iter("transition")], ["overlay", "overlay"])
        for picture in [e.text for e in root.iter() if e.tag in ("file", "from", "to")]:
            self.assertTrue(Path(picture).is_file(), picture)

    def test_only_the_fixtures_own_files_can_be_set(self):
        self.guest.APPEARANCE_SAVED = self.guest.RUNTIME / "appearance.json"
        writes = []

        def call_user(*command, timeout=15):
            writes.append(command)
            return "'x'"
        self.guest.call_user = call_user
        uri = self.guest.wallpaper("start", self.KEY)["uris"]["day.png"]
        self.guest.appearance("set", "picture-uri", uri)
        self.guest.appearance("set", "picture-uri-dark", uri)
        self.assertEqual(sum(command[1] == "set" for command in writes), 2)
        writes.clear()
        for bad in (uri + "x", uri + "\n", uri.replace("day.png", "../day.png"), "file:///etc/passwd"):
            with self.subTest(bad), self.assertRaises(ValueError):
                self.guest.appearance("set", "picture-uri", bad)
        self.assertEqual(writes, [])

    def test_the_probe_serves_the_action_and_its_stop_removes_the_files(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('elif action == "gates-wallpaper":', source)
        self.assertIn('wallpaper("stop", key)', source)


class ClockStepDesktop(PictureDesktop):
    """The guest for V-BACKGROUND-CLOCK-STEP: its wall clock can be stepped
    while the lane's own clock goes on."""

    def __init__(self, now, quirk=None):
        super().__init__(now, quirk)
        self.offset, self.stepped_at, self.steps = 0, None, []

    def clock(self):
        return super().clock() + self.offset

    def run(self, action, *args, timeout=30):
        if action == "gates-wallpaper" and args[0] == "step-slideshow":
            self.start = int(self.clock())
            if self.quirk == "boundary-near":
                self.start -= gates.STEP_STATIC_SECONDS - 3
            if (self.quirk or "").startswith("age-"):
                self.start -= int(self.quirk.removeprefix("age-"))
            return {"uri": "file:///run/fixture/step.xml", "start": self.start}
        if action != "gates-clock":
            return super().run(action, *args, timeout=timeout)
        self.steps.append(args[0])
        before = self.clock()
        if args[0] == "step":
            if self.quirk == "no-set-time":
                return {"gates_error": "PermissionError: clock_settime"}
            self.offset, self.stepped_at = int(args[1]), self.now[0]
        else:
            assert args[0] == "restore", args
            self.offset = 0
        return {"before": before, "now": self.clock()}

    def share(self):
        seen = self.clock()
        if self.quirk == "stale":
            seen -= self.offset
        if self.quirk == "slow" and self.offset and self.now[0] - self.stepped_at < 30:
            seen -= self.offset
        if self.quirk == "stale-after-restore" and self.stepped_at is not None and not self.offset:
            return 1
        static, blend = gates.STEP_STATIC_SECONDS, gates.BLEND_SECONDS
        phase = (seen - self.start) % (2 * (static + blend))
        if phase < static + blend:
            return max(0, (phase - static) / blend)
        return min(1, (2 * (static + blend) - phase) / blend)

    def read_ppm(self, _path):
        uri = self.settings["picture-uri"]
        if not uri.endswith("/step.xml"):
            return super().read_ppm(_path)
        width, height = gates.WIDTH, gates.HEIGHT
        share = self.share()
        data = bytearray(bytes(MAGENTA) * (width * height))
        if not (self.quirk == "fallback" and self.offset):
            for x, y in gates.PICTURE_POINTS.values():
                spot = self.placed(self.settings["picture-options"], x, y)
                day, night = (gates.picture_color(which, *spot) for which in ("day.png", "night.svg"))
                at = (y * width + x) * 3
                data[at:at + 3] = bytes(round(a + (b - a) * share) for a, b in zip(day, night))
        return width, height, bytes(data)


class BackgroundClockStepGate(unittest.TestCase):
    def run_gate(self, quirk=None):
        now, records = [0.0], {}
        desktop = ClockStepDesktop(now, quirk)

        def sleep(seconds):
            now[0] += seconds

        def monotonic():
            now[0] += 0.2
            return now[0]
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", sleep), \
                mock.patch("time.monotonic", monotonic):
            live = gates.Gates(desktop, desktop, out, lambda gate, ok, detail: records.__setitem__(gate, (ok, detail)),
                               desktop.read_ppm)
            live.gate("V-BACKGROUND-CLOCK-STEP", live.background_clock_step)
            self.assertTrue(Path(out, "desktop-gates", "background-clock-step.json").exists())
        # Pass or fail, the guest is as it was, its clock included.
        self.assertEqual(desktop.settings, desktop.ORIGINAL)
        self.assertEqual(desktop.workspace, 0)
        self.assertIsNone(desktop.files)
        self.assertEqual(desktop.offset, 0)
        return desktop, *records["V-BACKGROUND-CLOCK-STEP"]

    def test_the_gate_passes_long_before_the_slide_boundary(self):
        desktop, ok, detail = self.run_gate()
        self.assertTrue(ok, detail)
        self.assertEqual(desktop.steps[0], "step")
        self.assertIn("restore", desktop.steps)
        self.assertLess(desktop.now[0], gates.STEP_STATIC_SECONDS / 2)

    def test_the_gate_fails_on_each_fault_and_restores_the_clock(self):
        for quirk, message in (("stale", "did not follow the clock stepped forward"),
                               ("slow", "did not follow the clock stepped forward"),
                               ("fallback", "did not follow the clock stepped forward"),
                               ("stale-after-restore", "did not follow the clock put back"),
                               ("boundary-near", "slide boundary"), ("no-set-time", "clock_settime")):
            with self.subTest(quirk):
                desktop, ok, detail = self.run_gate(quirk)
                self.assertFalse(ok)
                self.assertIn(message, detail)
                # Too near the boundary the clock is never touched; else it is put back.
                self.assertEqual("restore" in desktop.steps, quirk != "boundary-near")

    def test_a_step_is_refused_once_it_could_reach_the_blend_back_to_day(self):
        limit = (2 * gates.STEP_STATIC_SECONDS + gates.BLEND_SECONDS - gates.STEP_SECONDS
                 - gates.STEP_DEADLINE_SECONDS)
        desktop, ok, detail = self.run_gate(f"age-{limit - 15}")
        self.assertTrue(ok, detail)
        desktop, ok, detail = self.run_gate(f"age-{limit + 1}")
        self.assertFalse(ok)
        self.assertIn("slide boundary", detail)
        self.assertNotIn("step", desktop.steps)

    def test_the_step_lands_in_the_night_slide_and_outlasts_the_deadline(self):
        static, blend = gates.STEP_STATIC_SECONDS, gates.BLEND_SECONDS
        self.assertGreater(gates.STEP_SECONDS, static + blend)
        self.assertLess(gates.STEP_SECONDS + 60, 2 * static + blend)
        self.assertGreater(static, 10 * gates.STEP_DEADLINE_SECONDS)

    def test_the_gate_runs_after_the_slideshow(self):
        at = gates.GATES.index("V-BACKGROUND-SLIDESHOW")
        self.assertEqual(gates.GATES[at + 1], "V-BACKGROUND-CLOCK-STEP")
        self.assertIn('gates.gate("V-BACKGROUND-CLOCK-STEP", gates.background_clock_step)',
                      Path(gates.__file__).read_text())


class GuestClockStep(unittest.TestCase):
    KEY = "ab" * 16
    BOOT = 500.0

    def setUp(self):
        self.guest = load_guest()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.guest.RUNTIME = Path(directory.name)
        self.guest.CLOCK_SAVED = Path(directory.name, "clock.json")
        self.wall, self.calls = 10_000.0, []
        self.active = {"chronyd.service"}

        self.broken = set()

        def run(argv, **kwargs):
            self.assertEqual(argv[0], "systemctl")
            verb, unit = argv[1], argv[-1]
            if verb == "is-active":
                return subprocess.CompletedProcess(argv, 0 if unit in self.active else 3)
            self.calls.append((verb, unit))
            if (verb, unit) in self.broken:
                raise subprocess.CalledProcessError(1, argv)
            (self.active.add if verb == "start" else self.active.discard)(unit)
            return subprocess.CompletedProcess(argv, 0)

        def settime(clock, value):
            self.assertEqual(clock, time.CLOCK_REALTIME)
            self.wall = value
        for patch in (mock.patch.object(self.guest.subprocess, "run", run),
                      mock.patch.object(self.guest.time, "time", lambda: self.wall),
                      mock.patch.object(self.guest.time, "clock_gettime", lambda _clock: self.BOOT),
                      mock.patch.object(self.guest.time, "clock_settime", settime)):
            patch.start()
            self.addCleanup(patch.stop)

    def test_a_step_holds_off_time_sync_and_restore_puts_both_back(self):
        value = self.guest.clock_step("step", "400")
        self.assertEqual(value, {"before": 10_000.0, "now": 10_400.0})
        self.assertEqual(self.active, set())
        self.BOOT += 7  # time the guest really spent
        value = self.guest.clock_step("restore")
        self.assertEqual(value, {"before": 10_400.0, "now": 10_007.0})
        self.assertEqual(self.active, {"chronyd.service"})
        self.assertEqual(self.calls, [("stop", "chronyd.service"), ("start", "chronyd.service")])
        # A second restore changes nothing.
        self.wall = 20_000.0
        self.assertEqual(self.guest.clock_step("restore"), {"before": 20_000.0, "now": 20_000.0})

    def test_a_unit_that_fails_to_start_does_not_keep_the_others_stopped(self):
        self.active = {"chronyd.service", "systemd-timesyncd.service"}
        self.guest.clock_step("step", "400")
        self.broken = {("start", "chronyd.service")}
        with self.assertRaisesRegex(RuntimeError, "chronyd.service"):
            self.guest.clock_step("restore")
        self.assertEqual(self.active, {"systemd-timesyncd.service"})
        self.assertEqual(self.wall, 10_000.0)
        # What is left to do is kept for the next try.
        self.broken = set()
        self.guest.clock_step("restore")
        self.assertEqual(self.active, {"chronyd.service", "systemd-timesyncd.service"})
        self.assertFalse(self.guest.CLOCK_SAVED.exists())

    def test_a_refused_clock_still_starts_time_sync_again(self):
        self.guest.clock_step("step", "400")
        with mock.patch.object(self.guest.time, "clock_settime", side_effect=PermissionError("clock_settime")), \
                self.assertRaisesRegex(RuntimeError, "clock_settime"):
            self.guest.clock_step("restore")
        self.assertEqual(self.active, {"chronyd.service"})
        self.assertTrue(self.guest.CLOCK_SAVED.exists())

    def test_stop_cleans_up_although_the_clock_cannot_be_restored(self):
        done, absent = [], Path(self.guest.RUNTIME, "absent")
        fakes = {"fixtures": lambda key: {}, "tray": lambda *a: {"stopped": []},
                 "notify": lambda *a: {"stopped": []}, "portal_dir": lambda key: absent,
                 "sound_release": lambda key: {"errors": []},
                 "search": lambda *a: done.append("search"), "apps": lambda *a: {"removed": []},
                 "wallpaper": lambda *a: done.append("wallpaper"), "settings_log": lambda key: absent,
                 "scene": lambda: {"windows": []}, "wait_for": lambda probe, *a: self.assertTrue(probe())}
        for name, fake in fakes.items():
            setattr(self.guest, name, fake)
        for broken in ("{", '{"offset": 0, "units": ["chronyd.service"]}'):
            with self.subTest(broken):
                done.clear()
                self.guest.CLOCK_SAVED.write_text(broken)
                self.broken = {("start", "chronyd.service")}
                with self.assertRaisesRegex(RuntimeError, "clock not restored"):
                    self.guest.stop(self.KEY)
                self.assertEqual(done, ["search", "wallpaper"])

    def test_bad_steps_are_refused(self):
        for args in (("step", "0"), ("step", "3601"), ("step", "-400"), ("step",), ("sleep",)):
            with self.subTest(args=args), self.assertRaises((ValueError, TypeError)):
                self.guest.clock_step(*args)
        self.assertEqual((self.wall, self.calls), (10_000.0, []))
        self.guest.clock_step("step", "400")
        with self.assertRaises(RuntimeError):  # the saved offset is the true one
            self.guest.clock_step("step", "400")
        self.assertEqual(self.wall, 10_400.0)

    def test_the_step_slideshow_has_long_slides_and_may_be_set(self):
        self.guest.wallpaper("start", self.KEY)
        show = self.guest.wallpaper("step-slideshow", self.KEY)
        root = ElementTree.parse(show["uri"].removeprefix("file://")).getroot()
        slides = [float(e.find("duration").text) for e in root if e.tag != "starttime"]
        self.assertEqual(slides, [gates.STEP_STATIC_SECONDS, gates.BLEND_SECONDS] * 2)
        self.assertTrue(self.guest.PICTURE_URI.fullmatch(show["uri"]))

    def test_the_probe_serves_the_action_and_its_stop_restores_the_clock(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('elif action == "gates-clock":', source)
        self.assertIn('clock_step("restore")', source)


class GuestStockBackground(unittest.TestCase):
    """gates-stock-background against a fake package and a fake loader."""

    def setUp(self):
        self.guest = load_guest()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.guest.STOCK_PROPERTIES = self.root / "gnome-background-properties"
        self.guest.STOCK_PROPERTIES.mkdir()
        self.guest.SHIPPED_PACKAGES = self.root / "shipped-packages.txt"
        self.guest.SHIPPED_PACKAGES.write_text("glycin 2-1\ngnome-backgrounds 51.0.1-1\n")
        self.packages = {"gnome-backgrounds": "51.0.1-1", "glycin": "2.2.6-2"}
        self.files, self.calls = [], []

        def run(command, **_):
            self.assertEqual(command[0], "pacman")
            if command[-1] not in self.packages:
                return subprocess.CompletedProcess(command, 1, "", "error: package was not found\n")
            out = {"-Q": f"{command[-1]} {self.packages[command[-1]]}\n",
                   "-Qlq": "".join(f"{path}\n" for path in self.files)}[command[1]]
            return subprocess.CompletedProcess(command, 0, out, "")
        patcher = mock.patch.object(self.guest.subprocess, "run", run)
        patcher.start()
        self.addCleanup(patcher.stop)

        def call_user(*command, timeout=15):
            self.calls.append(command)
            return json.dumps({"size": [4096, 4096], **({"patches": [[1, 2, 3, 0]]} if len(command) > 4 else {})})
        self.guest.call_user = call_user

    def wallpaper(self, name, light, dark, options="zoom", owned=True, deleted="false"):
        pictures = [self.root / each for each in (light, dark) if each]
        for picture in pictures:
            picture.write_bytes(picture.name.encode())
        properties = self.guest.STOCK_PROPERTIES / name
        properties.write_text(
            '<?xml version="1.0"?>\n<!DOCTYPE wallpapers SYSTEM "gnome-wp-list.dtd">\n<wallpapers>'
            f'<wallpaper deleted="{deleted}"><name>x</name><filename>{self.root / light}</filename>'
            + (f"<filename-dark>{self.root / dark}</filename-dark>" if dark else "")
            + f"<options>{options}</options></wallpaper></wallpapers>\n")
        if owned:
            self.files += [properties, *pictures]

    def test_the_default_pair_is_preferred_and_identified(self):
        self.wallpaper("aaa.xml", "a-l.jxl", "a-d.jxl")
        self.wallpaper("adwaita.xml", "adwaita-l.jxl", "adwaita-d.jxl")
        found = self.guest.stock_background("find")
        self.assertEqual(found["packages"], self.packages)
        self.assertEqual(found["shipped"], "gnome-backgrounds 51.0.1-1")
        self.assertEqual((found["properties"], found["options"]),
                         (str(self.guest.STOCK_PROPERTIES / "adwaita.xml"), "zoom"))
        for role, name in (("light", "adwaita-l.jxl"), ("dark", "adwaita-d.jxl")):
            self.assertEqual(found[role], {
                "path": str(self.root / name), "uri": (self.root / name).as_uri(),
                "sha256": hashlib.sha256(name.encode()).hexdigest(), "size": [4096, 4096]})

    def test_another_complete_zoomed_pair_of_the_package_will_do(self):
        self.wallpaper("a.xml", "a-l.jxl", None)
        self.wallpaper("b.xml", "b-l.jxl", "b-d.jxl", options="wallpaper")
        self.wallpaper("c.xml", "c-l.jxl", "c-d.jxl", owned=False)
        self.wallpaper("d.xml", "d-l.jxl", "d-d.jxl", deleted="true")
        self.wallpaper("e.xml", "e-l.xml", "e-d.xml")
        with self.assertRaisesRegex(RuntimeError, "no zoomed light/dark pair"):
            self.guest.stock_background("find")
        self.wallpaper("f.xml", "f-l.jxl", "f-d.jxl")
        self.assertEqual(self.guest.stock_background("find")["dark"]["path"], str(self.root / "f-d.jxl"))

    def test_a_missing_package_is_an_error(self):
        del self.packages["gnome-backgrounds"]
        with self.assertRaisesRegex(RuntimeError, "gnome-backgrounds is not installed"):
            self.guest.stock_background("find")

    def test_the_session_user_decodes_the_named_picture_and_errors_pass_through(self):
        self.wallpaper("adwaita.xml", "adwaita-l.jxl", "adwaita-d.jxl")
        self.assertEqual(self.guest.stock_background("patches", "dark", "16", "16", "0,768 5,6")["patches"],
                         [[1, 2, 3, 0]])
        self.assertEqual(self.calls[-1][2:], ("--picture", str(self.root / "adwaita-d.jxl"), "16", "16", "0,768 5,6"))
        self.guest.call_user = lambda *command, **_: '{"gates_error": "Error: no loader"}'
        for args in (("find",), ("patches", "light", "16", "16", "0,0")):
            with self.assertRaisesRegex(RuntimeError, "no loader"):
                self.guest.stock_background(*args)
        for args in ((), ("find", "x"), ("patches", "middle", "1", "1", "0,0"), ("patches", "light")):
            with self.subTest(args), self.assertRaises(ValueError):
                self.guest.stock_background(*args)

    def test_a_patch_is_the_mean_and_spread_of_its_own_pixels(self):
        # 4x3 RGBA, 2 bytes of padding a row; red counts pixels, green marks one.
        data = b"".join(b"".join(bytes((y * 4 + x, 90 if (x, y) == (3, 2) else 0, 7, 255)) for x in range(4)) + b"\0\0"
                        for y in range(3))
        self.assertEqual(self.guest.picture_patches(data, (4, 3), 18, 2, 2, "0,0 2,1"),
                         [[2.5, 0.0, 7.0, 5], [8.5, 22.5, 7.0, 90]])
        for corners in ("3,0", "0,2", "-1,0", "x"):
            with self.subTest(corners), self.assertRaises(ValueError):
                self.guest.picture_patches(data, (4, 3), 18, 2, 2, corners)
        with self.assertRaises(ValueError):
            self.guest.picture_patches(data, (4, 3), 18, 0, 2, "0,0")

    def test_the_loaders_display_p3_colours_become_srgb(self):
        # Glycin 2.2 hands GNOME's JPEG XL defaults over in Display P3, tagged
        # CICP 12/13; the second colour is one of adwaita-l.jxl's and lcms's sRGB for it.
        for color, want in (((255, 255, 255), (255, 255, 255)), ((58.6, 45.1, 253.7), (61.1, 44.5, 255)),
                            ((255, 0, 0), (255, 0, 0)), ((0, 0, 0), (0, 0, 0))):
            for got, channel in zip(self.guest.srgb_color(color, (12, 13)), want, strict=True):
                self.assertAlmostEqual(got, channel, delta=0.6)
        for tag in (None, (1, 13)):
            self.assertEqual(self.guest.srgb_color((58.6, 45.1, 253.7), tag), [58.6, 45.1, 253.7])
        with self.assertRaisesRegex(RuntimeError, "9/16"):
            self.guest.srgb_color((1, 2, 3), (9, 16))

    def test_the_probe_serves_the_action(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('elif action == "gates-stock-background":', source)
        self.assertIn('sys.argv[1] == "--picture"', source)


class Tray(unittest.TestCase):
    def test_item_point_is_the_top_bar_origin_plus_window_extents(self):
        item = {"name": gates.TRAY_TITLE, "showing": True, "toplevel": "Top Bar", "extents": [1000, 2, 28, 28]}
        self.assertEqual(gates.tray_point({"nodes": [item]}, scene()), (1014, 16))
        other = {**item, "extents": [900, 2, 28, 28]}
        for nodes in ([], [{**item, "showing": False}], [item, other], [{**item, "extents": [1000, 2, 0, 0]}]):
            with self.subTest(nodes=nodes):
                self.assertIsNone(gates.tray_point({"nodes": nodes}, scene()))
        self.assertIsNone(gates.tray_point({"nodes": [item]}, scene(layers=[])))

    def test_gtk_menu_button_reports_one_item_twice_and_the_inner_one_is_clicked(self):
        # Measured on the installed Marlin session (#1153 marlin-vm): the
        # MenuButton's outer button and its inner toggle button share the name.
        outer = {"name": gates.TRAY_TITLE, "role": "button", "showing": True, "toplevel": "Top Bar",
                 "extents": [1124, 0, 48, 32]}
        inner = {**outer, "role": "toggle button", "extents": [1127, 3, 42, 26]}
        self.assertEqual(gates.tray_point({"nodes": [outer, inner]}, scene()), (1148, 16))


class A11yClient(unittest.TestCase):
    def flips(self, false_client=False, true_client=True, compositor=(False, True)):
        return {"steps": [{"set": "false", "client": false_client, "compositor": compositor[0]},
                          {"set": "true", "client": true_client, "compositor": compositor[1]}]}

    def test_both_flips_reaching_client_and_compositor_pass(self):
        self.assertEqual(gates.a11y_client_problems(self.flips()), [])

    def test_a_client_or_compositor_that_ignores_a_flip_fails(self):
        self.assertTrue(gates.a11y_client_problems(self.flips(false_client=True)))
        self.assertTrue(gates.a11y_client_problems(self.flips(compositor=(True, True))))
        self.assertTrue(gates.a11y_client_problems({"steps": []}))
        self.assertTrue(gates.a11y_client_problems({}))

    def test_the_gate_is_run_and_the_guest_probe_serves_it(self):
        self.assertIn("V-A11Y-CLIENT", gates.GATES)
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-a11y-client"', source)


class A11yRestartSession:
    """A session whose shell, menu and settings follow the gate's own input.
    `broken` names the one thing that goes wrong."""
    BYSTANDER = {"app_id": "org.tuna.VmGates.nk.bystander", "alive": True}
    OLD, NEW = {"pid": 900, "start_ticks": 5000}, {"pid": 4200, "start_ticks": 90000}

    def __init__(self, broken=None):
        self.broken = broken
        self.settings = {"always-show": "false", "visual-bell": "false"}
        self.shell, self.used = dict(self.OLD), 0
        self.menu, self.focus, self.dialog, self.typed = False, 0, False, ""
        self.windows = [{"id": 10, "app_id": self.BYSTANDER["app_id"]}]
        self.pressed, self.clicks = [], []

    @property
    def restarted(self):
        return self.shell == self.NEW

    # QMP
    def keys(self, *names):
        self.pressed.append(names)
        if names == ("alt", "f2"):
            self.dialog, self.typed = True, ""
        elif names == ("esc",):
            self.menu = self.dialog = False
        elif names == ("tab",) and self.menu:
            self.focus += 1
        elif names == ("spc",) and self.menu and self.focus == 2:
            self.settings["visual-bell"] = "false" if self.settings["visual-bell"] == "true" else "true"
        elif self.dialog and names == ("ret",):
            self.dialog = False
            if self.typed == "r" and self.broken != "no restart":
                self.restart()
        elif self.dialog:
            self.typed += names[0]

    def restart(self):
        self.shell = dict(self.NEW)
        self.used += self.broken == "crash"
        if self.broken == "bell lost":
            self.settings["visual-bell"] = "false"
        if self.broken == "window lost":
            self.windows = []

    def click(self, x, y):
        self.clicks.append((x, y))
        self.menu, self.focus = self.indicator(), 0

    # What the shell shows.
    def indicator(self):
        if self.restarted and self.broken == "indicator lost":
            return False
        return "true" in self.settings.values()

    def nodes(self):
        found = [{"role": "toggle button", "name": "Activities", "extents": [0, 0, 60, 32]}]
        if self.indicator():
            found += [{"role": "button", "name": "Accessibility", "extents": [1000, 0, 48, 32]},
                      {"role": "toggle button", "name": "Accessibility", "extents": [1003, 3, 42, 26]}]
        if self.menu:
            checked = self.settings["visual-bell"] == "true"
            if self.restarted and self.broken == "row unchecked":
                checked = False
            found.append({"role": "check box", "name": "Visual Alerts", "extents": [0, 90, 160, 24],
                          "checked": checked, "focused": self.focus == 2})
        return [{"checked": False, "focused": False, "toplevel": "Top Bar", **node} for node in found]

    def scene(self):
        layers = [BAR, *([{"namespace": "tuna-run-dialog", "rect": [0, 0, 1280, 800]}] if self.dialog else [])]
        return scene(windows=list(self.windows), layers=layers)

    # The guest probe.
    def menu_setting(self, action, name=None, value=None):
        if action == "set":
            self.settings[name] = value
        return dict(self.settings)

    def client(self, _key, version):
        follows = self.broken != "gtk3 deaf"
        return {"gtk": int(float(version)), "steps": [
            {"set": "false", "client": not follows, "compositor": False},
            {"set": "true", "client": True, "compositor": True}]}

    def agent(self):
        return FakeAgent({
            "gates-state": lambda *_: {"fixtures": {"bystander": self.BYSTANDER}, "scene": self.scene()},
            "gates-shell": lambda *_: {"shells": [dict(self.shell)], "supervised": self.shell["pid"],
                                       "restarts_used": self.used},
            "gates-a11y": lambda *_: {"nodes": self.nodes(), "scene": self.scene()},
            "gates-a11y-menu": self.menu_setting,
            "gates-a11y-client": self.client})


class A11yRestart(unittest.TestCase):
    def drive(self, broken=None):
        session, records = A11yRestartSession(broken), {}
        clock = [0.0]
        fake_time = mock.Mock(time=lambda: clock[0], monotonic=lambda: clock[0],
                              sleep=lambda seconds: clock.__setitem__(0, clock[0] + seconds))
        with tempfile.TemporaryDirectory() as out, mock.patch.object(gates, "time", fake_time):
            g = gates.Gates(session, session.agent(), out,
                            lambda name, ok, detail: records.__setitem__(name, (ok, detail)), read_ppm=None)
            g.frame = lambda label: None
            g.gate("V-A11Y-RESTART", g.a11y_restart)
        return session, records["V-A11Y-RESTART"], g.shell_restarts

    def test_the_menu_outlives_one_restart_by_real_keys_and_everything_is_put_back(self):
        session, (ok, detail), restarts = self.drive()
        self.assertTrue(ok, detail)
        self.assertEqual(restarts, [{"old": session.OLD, "new": session.NEW}])
        self.assertEqual(session.settings, {"always-show": "false", "visual-bell": "false"})
        self.assertEqual(session.pressed.count(("alt", "f2")), 1)
        self.assertEqual(session.clicks, [(1024, 16)] * 2)
        self.assertFalse(session.menu or session.dialog)

    def test_each_broken_session_fails_and_is_still_put_back(self):
        for broken, message in {"no restart": "did not restart", "crash": "crash budget",
                                "bell lost": "visual-bell", "indicator lost": "indicator",
                                "row unchecked": "unchecked", "window lost": "windows",
                                "gtk3 deaf": "external client"}.items():
            with self.subTest(broken=broken):
                session, (ok, detail), restarts = self.drive(broken)
                self.assertFalse(ok)
                self.assertIn(message, detail)
                self.assertEqual(session.settings, {"always-show": "false", "visual-bell": "false"})
                self.assertFalse(session.menu or session.dialog)
                # A restart that happened is reported even when the gate fails.
                self.assertEqual(len(restarts), 0 if broken == "no restart" else 1)

    def test_the_client_must_be_the_toolkit_the_gate_asked_for(self):
        steps = A11yClient().flips()
        self.assertEqual(gates.a11y_client_problems({**steps, "gtk": 3}, gtk=3), [])
        self.assertTrue(gates.a11y_client_problems({**steps, "gtk": 4}, gtk=3))
        self.assertTrue(gates.a11y_client_problems(steps, gtk=3))

    def test_the_gate_follows_the_client_gate_and_the_guest_probe_serves_it(self):
        index = gates.GATES.index("V-A11Y-RESTART")
        self.assertEqual(gates.GATES[index - 1], "V-A11Y-CLIENT")
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        for action in ("gates-shell", "gates-a11y-menu"):
            self.assertIn(f'action == "{action}"', source)
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        self.assertIn("before = baseline_after_restarts(before, restarts)", lane)

    def test_the_lifecycle_baseline_takes_only_the_reported_restart(self):
        def row(pid, ticks, executable):
            return {"pid": pid, "uid": 1000, "executable": executable, "start_ticks": ticks}
        shell, disks = row(900, 5000, "tuna-shell-gtk"), row(1200, 6000, "gnome-disks")
        before = {"session": {"Id": "2"}, "processes": [shell, disks]}
        restart = {"old": A11yRestartSession.OLD, "new": A11yRestartSession.NEW}
        self.assertEqual(gates.baseline_after_restarts(before, []), before)
        after = gates.baseline_after_restarts(before, [restart])
        self.assertEqual(after, {"session": {"Id": "2"}, "processes": [disks, row(4200, 90000, "tuna-shell-gtk")]})
        self.assertEqual(before["processes"], [shell, disks])
        # A shell that had already been replaced behind the lane's back.
        for old in ({"pid": 901, "start_ticks": 5000}, {"pid": 900, "start_ticks": 5001},
                    {"pid": 1200, "start_ticks": 6000}):
            with self.subTest(old=old), self.assertRaises(RuntimeError):
                gates.baseline_after_restarts(before, [{**restart, "old": old}])

    def test_the_guest_reads_and_writes_only_the_two_menu_keys(self):
        guest = load_guest()
        values = {"always-show-universal-access-status": "false", "visual-bell": "false"}
        writes = []

        def call_user(_gsettings, operation, _schema, key, value=None):
            if operation == "set":
                writes.append((key, value))
                values[key] = value
            return values[key]
        with mock.patch.object(guest, "call_user", call_user):
            self.assertEqual(guest.a11y_menu("get"), {"always-show": "false", "visual-bell": "false"})
            self.assertEqual(guest.a11y_menu("set", "always-show", "true"),
                             {"always-show": "true", "visual-bell": "false"})
            for args in (("set",), ("set", "always-show"), ("set", "high-contrast", "true"),
                         ("set", "visual-bell", "1"), ("get", "visual-bell"), ("reset",)):
                with self.subTest(args), self.assertRaises(ValueError):
                    guest.a11y_menu(*args)
        self.assertEqual(writes, [("always-show-universal-access-status", "true")])

    def test_the_guest_identifies_the_shell_while_none_or_one_runs(self):
        guest = load_guest()
        with tempfile.TemporaryDirectory() as out:
            state = Path(out, "state.json")
            state.write_text(json.dumps({"shell": {"pid": os.getpid(), "restarts_used": 0}}))
            with mock.patch.object(guest, "SCENE", state):
                with mock.patch.object(guest, "owned_processes", return_value=[os.getpid()]):
                    value = guest.shell_identity()
                self.assertEqual([s["pid"] for s in value["shells"]], [os.getpid()])
                self.assertGreater(value["shells"][0]["start_ticks"], 0)
                self.assertEqual((value["supervised"], value["restarts_used"]), (os.getpid(), 0))
                with mock.patch.object(guest, "owned_processes", return_value=[]):
                    self.assertEqual(guest.shell_identity()["shells"], [])


class A11yFocusSession:
    """The installed top bar as V-A11Y-FOCUS sees it: a focus fill lit by the
    gate's keys, cleared by GTK's seconds timer, on a clock each capture
    advances. `broken` names the one thing that goes wrong."""
    PILLS = {"Activities": (3, 3, 62, 26), "Date and Time": (570, 3, 140, 26), "System": (1190, 3, 84, 26)}
    ORIGINAL = 7

    def __init__(self, broken=None, start=100.0, capture=0.04):
        self.broken, self.now, self.capture = broken, start, capture
        self.timeout, self.focused, self.lit, self.clears = self.ORIGINAL, None, (), None
        self.pressed, self.sets, self.shell, self.stalled = [], [], 900, False

    # The lane's clock.
    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    # QMP
    def keys(self, *names):
        self.pressed.append(names)
        if names == ("esc",):
            self.focused, self.lit = None, ()
        else:
            self.focused = {("ctrl", "alt", "tab"): "Activities", ("tab",): "Date and Time",
                            ("shift", "tab"): "Activities"}[names]
            self.lit = {"wrong control": ("System",), "two lit": (self.focused, "System"),
                        "no fill": ()}.get(self.broken, (self.focused,))
            self.clears = self.expiry(self.now + 0.1)
        self.now += 0.15

    def expiry(self, shown):
        """g_timeout_add_seconds: whole seconds, then onto one sub-second
        phase, a quarter second early at most (GLib g_timeout_set_expiration)."""
        if self.timeout == 0:
            return shown + 6 if self.broken == "zero clears" else None
        seconds = 3 if self.timeout < 0 or self.broken == "ignores the setting" else self.timeout
        if self.broken == "early":
            seconds -= 1
        if self.broken == "never clears":
            return None
        due = shown + seconds - 0.3
        rest = due % 1
        return due - rest + (1 if rest >= 0.25 else 0) + 0.3

    def tick(self):
        if self.clears is not None and self.now >= self.clears:
            if self.lit and self.broken == "focus lost":
                self.focused = None
            self.lit = ()

    def frame(self, path):
        self.cmd("screendump", filename=path, format="png")

    def cmd(self, name, **args):
        if name != "screendump":
            return
        Path(args["filename"]).touch()
        self.tick()
        self.shown = self.lit
        self.now += self.capture
        if self.broken == "one stall" and not self.stalled and self.timeout == 2 and self.lit:
            self.now, self.stalled = self.now + 2.2, True

    def read_ppm(self, _path):
        pixels = bytearray(b"\x5a" * (gates.WIDTH * gates.HEIGHT * 3))
        pixels[:gates.WIDTH * 32 * 3] = bytes(gates.WIDTH * 32 * 3)
        level = 71 if self.broken == "open fill" else 43
        for name, (x, y, w, h) in self.PILLS.items():
            for row in range(y, y + h):
                at = (row * gates.WIDTH + x) * 3
                if name in self.shown:
                    pixels[at:at + w * 3] = bytes((level,)) * (w * 3)
                if y + 8 <= row < y + 18:  # the label, which differs in every frame
                    text = at + (15 + int(self.now * 10) % 8) * 3
                    pixels[text:text + 90] = b"\xff" * 90
        return gates.WIDTH, gates.HEIGHT, bytes(pixels)

    # The guest probe.
    def setting(self, action, value=None):
        if action == "set":
            if self.broken == "set fails" and str(value) == "5":
                return {"gates_error": "RuntimeError: no gsettings"}
            self.sets.append(int(value))
            self.timeout = int(value)
            if self.broken == "shell restarts":
                self.shell = 901
        if action == "restore":
            self.timeout = self.ORIGINAL
        return {"timeout": self.timeout, **({"gtk": "4.24.1", "property": self.broken != "no property"}
                                            if action == "get" else {})}

    def nodes(self):
        self.now += 0.7
        self.tick()
        found = []
        for name, (x, y, w, h) in self.PILLS.items():
            if name != "Activities":
                found.append({"role": "button", "name": name, "extents": [x - 3, 0, w + 6, 32], "focused": False})
            found.append({"role": "toggle button", "name": name, "extents": [x, y, w, h],
                          "focused": name == self.focused})
        return found

    def agent(self):
        return FakeAgent({"gates-state": lambda *_: {"fixtures": {}, "scene": scene()},
                          "gates-shell": lambda *_: {"shells": [{"pid": self.shell, "start_ticks": 5}],
                                                     "supervised": self.shell, "restarts_used": 0},
                          "gates-a11y": lambda *_: {"nodes": self.nodes(), "scene": scene()},
                          "gates-a11y-focus": self.setting})


class A11yFocus(unittest.TestCase):
    def drive(self, broken=None, **options):
        session, records = A11yFocusSession(broken, **options), {}
        fake_time = mock.Mock(time=session.monotonic, monotonic=session.monotonic, sleep=session.sleep)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(gates, "time", fake_time):
            g = gates.Gates(session, session.agent(), out,
                            lambda name, ok, detail: records.__setitem__(name, (ok, detail)), session.read_ppm)
            g.gate("V-A11Y-FOCUS", g.a11y_focus)
            saved = json.loads(Path(out, "desktop-gates", "a11y-focus.json").read_text())
            files = sorted(p.name for p in Path(out, "desktop-gates").glob("a11y-focus-*.png"))
        return session, records["V-A11Y-FOCUS"], saved, files

    def test_each_timeout_clears_the_fill_live_and_everything_is_put_back(self):
        # Whatever sub-second phase the toolkit's timer has against the keys.
        for start in (100.0, 100.15, 100.3, 100.45, 100.6, 100.75, 100.9):
            with self.subTest(start=start):
                session, (ok, detail), saved, files = self.drive(start=start)
                self.assertTrue(ok, detail)
                self.assertEqual(list(dict.fromkeys(session.sets)), [-1, 2, 5, 0])
                self.assertEqual(session.pressed[0], ("ctrl", "alt", "tab"))
                self.assertLessEqual({("tab",), ("shift", "tab")}, set(session.pressed))
                self.assertEqual((session.timeout, session.focused), (session.ORIGINAL, None))
                self.assertEqual(session.pressed[-1], ("esc",))
                self.assertEqual((saved["toolkit"]["gtk"], saved["toolkit"]["property"]), ("4.24.1", True))
                for label in ("default", "two", "five", "forever"):
                    for moment in ("before", "lit", "end"):
                        self.assertIn(f"a11y-focus-{label}-{moment}.png", files)

    def test_each_fault_fails_and_the_setting_and_focus_are_still_put_back(self):
        for broken, message in {"no property": "gtk-keyboard-focus-visible-timeout",
                                "early": "cleared too early", "never clears": "never cleared",
                                "zero clears": "cleared at", "ignores the setting": "2 s",
                                "wrong control": "System lit", "two lit": "System lit",
                                "no fill": "showed no focus fill", "open fill": "not the focus fill",
                                "focus lost": "keyboard focus", "set fails": "no gsettings",
                                "shell restarts": "restarted"}.items():
            with self.subTest(broken=broken):
                session, (ok, detail), _, _ = self.drive(broken)
                self.assertFalse(ok)
                self.assertIn(message, detail)
                self.assertEqual((session.timeout, session.focused, session.lit), (session.ORIGINAL, None, ()))
                self.assertEqual(session.pressed[-1], ("esc",))

    def test_a_missing_property_is_refused_before_any_timing(self):
        session, (ok, _), _, _ = self.drive("no property")
        self.assertFalse(ok)
        self.assertEqual((session.sets, session.pressed), ([], [("esc",)]))

    def test_a_slow_capture_is_timed_again_not_judged(self):
        session, (ok, detail), saved, _ = self.drive("one stall")
        self.assertTrue(session.stalled)
        self.assertTrue(ok, detail)
        self.assertGreater(len([run for run in saved["runs"] if run["case"] == "two"]), 1)
        _, (ok, detail), _, _ = self.drive(capture=0.4)
        self.assertFalse(ok)
        self.assertIn("too slow", detail)

    def test_two_three_and_five_seconds_cannot_be_confused(self):
        def run(cleared, step=0.05):
            samples, now = [], 10.15
            while now < 10 + cleared + 0.2:
                lit = 10.1 <= now < 10.1 + cleared
                samples.append({"start": now, "end": now + step,
                                "levels": {"Activities": [float(lit)] * 3, "System": [0.0] * 3}})
                now += step
            return {"target": "Activities", "key": 10.0, "samples": samples}
        for real in (2, 3, 5):
            for judged in (2, 3, 5):
                for drift in (-0.25, 0, 0.25, 0.5, 0.75):
                    with self.subTest(real=real, judged=judged, drift=drift):
                        verdict, _, _ = gates.focus_verdict(run(real + drift), judged)
                        if real != judged:
                            self.assertNotEqual(verdict, "pass")
                        else:
                            self.assertNotEqual(verdict, "fail")
            self.assertEqual(gates.focus_verdict(run(real + 0.25), real)[0], "pass")

    def test_the_gate_follows_the_restart_gate_and_the_guest_probe_serves_it(self):
        index = gates.GATES.index("V-A11Y-FOCUS")
        self.assertEqual(gates.GATES[index - 1], "V-A11Y-RESTART")
        self.assertLess(gates.__doc__.index("V-A11Y-RESTART "), gates.__doc__.index("V-A11Y-FOCUS "))
        source = (ROOT / "scripts" / "lib" / "vm_desktop_gates.py").read_text()
        self.assertRegex(source, r'gates\.gate\("V-A11Y-RESTART", gates\.a11y_restart\)\n'
                                 r' +gates\.gate\("V-A11Y-FOCUS", gates\.a11y_focus\)')
        guest = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-a11y-focus"', guest)

    def test_the_guest_sets_only_the_gates_values_and_the_original(self):
        guest, stored, writes = load_guest(), ["12"], []

        def call_user(*command, timeout=15):
            if "--gtk-focus-property" in command:
                return json.dumps({"gtk": "4.24.1", "property": True})
            self.assertEqual(command[0], "gsettings")
            self.assertEqual(command[2:4], ("org.gnome.desktop.a11y.interface", "keyboard-focus-visible-timeout"))
            if command[1] == "set":
                writes.append(command[4])
                stored[0] = command[4]
            return stored[0]
        with tempfile.TemporaryDirectory() as out, mock.patch.object(guest, "call_user", call_user), \
                mock.patch.object(guest, "FOCUS_SAVED", Path(out, "saved")):
            with self.assertRaises(ValueError):
                guest.a11y_focus("set", "2")  # nothing saved to go back to
            self.assertEqual(guest.a11y_focus("get"), {"timeout": 12, "gtk": "4.24.1", "property": True})
            for value in ("-1", "2", "5", "0"):
                self.assertEqual(guest.a11y_focus("set", value), {"timeout": int(value)})
            for args in (("set",), ("set", "3"), ("set", "12"), ("set", "2; id"), ("get", "2"),
                         ("restore", "2"), ("reset",)):
                with self.subTest(args), self.assertRaises(ValueError):
                    guest.a11y_focus(*args)
            self.assertEqual(guest.a11y_focus("restore"), {"timeout": 12})
            self.assertFalse(Path(out, "saved").exists())
        self.assertEqual(writes, ["-1", "2", "5", "0", "12"])


HUNG_APP = "org.tuna.VmGates.nab.hung"
HUNG = {"id": 7, "app_id": HUNG_APP, "rect": [280, 206, 720, 420], "buffer_rect": [266, 194, 748, 448],
        "x11_window_id": None}
CLOSE_LAYER = {"namespace": "tuna-close-dialog", "rect": HUNG["rect"]}
# Origins leave out the ancestors' padding, as GTK 4.22 reports them.
CLOSE_NODES = [
    {"role": "alert", "name": f"\u201c{HUNG_APP}\u201d Is Not Responding", "extents": [100, 110, 520, 200]},
    {"role": "label", "name": f"\u201c{HUNG_APP}\u201d Is Not Responding", "extents": [0, 0, 472, 40]},
    {"role": "button", "name": "Force Quit", "extents": [0, 109, 230, 43]},
    {"role": "label", "name": "Force Quit", "extents": [80, 120, 70, 20]},
    {"role": "button", "name": "Wait", "extents": [242, 109, 230, 43]},
    {"role": "label", "name": "Wait", "extents": [340, 120, 30, 20]}]


class CloseDialog(unittest.TestCase):
    up = scene(windows=[HUNG], layers=[BAR, CLOSE_LAYER])
    down = scene(windows=[HUNG])

    def test_the_gate_runs_last_and_the_guest_probe_serves_it(self):
        self.assertEqual(gates.GATES[-1], "V-CLOSE-DIALOG")
        guest = load_guest()
        self.assertIn("hung", guest.ROLES)
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-hang"', source)

    def test_a_responsive_window_gets_no_dialog_for_longer_than_the_timeout(self):
        quiet = [{"t": t, "scene": self.down} for t in range(9)]
        self.assertEqual(gates.responsive_problems(quiet, 7), [])
        self.assertTrue(gates.responsive_problems([*quiet, {"t": 9, "scene": self.up}], 7))
        self.assertTrue(gates.responsive_problems(quiet[:4], 7))  # shorter than check-alive-timeout
        self.assertTrue(gates.responsive_problems([], 7))
        self.assertTrue(gates.responsive_problems([*quiet, {"t": 9, "scene": scene()}], 7))

    def test_the_dialog_names_the_app_and_offers_both_buttons(self):
        self.assertEqual(gates.close_dialog_problems(CLOSE_NODES, self.up, HUNG_APP), [])
        for name in ("Force Quit", "Wait"):
            with self.subTest(missing=name):
                nodes = [n for n in CLOSE_NODES if n["name"] != name or n["role"] == "label"]
                self.assertIn(name, "; ".join(gates.close_dialog_problems(nodes, self.up, HUNG_APP)))
        self.assertTrue(gates.close_dialog_problems(CLOSE_NODES, self.up, "org.other.App"))
        self.assertTrue(gates.close_dialog_problems(CLOSE_NODES, self.down, HUNG_APP))

    def test_buttons_are_placed_by_size_against_the_cards_edges(self):
        # 24 px of padding on each side: 520 = 24 + 230 + 12 + 230 + 24.
        self.assertEqual(gates.close_dialog_point(CLOSE_NODES, self.up, HUNG_APP, "Force Quit"),
                         (280 + 100 + 24 + 115, 206 + 110 + 200 - 24 - 22))
        self.assertEqual(gates.close_dialog_point(CLOSE_NODES, self.up, HUNG_APP, "Wait"),
                         (280 + 100 + 24 + 242 + 115, 206 + 110 + 200 - 24 - 22))
        # GTK 4.14 reports each content box: past the card's 24 px and the
        # button's own 12x9 px padding. The place clicked is the same.
        older = [{**n, "extents": [n["extents"][0] + dx, n["extents"][1] + dy, *n["extents"][2:]]}
                 for n, (dx, dy) in zip(CLOSE_NODES, [(24, 24), (124, 134), (136, 149), (136, 149), (136, 149),
                                                      (136, 149)])]
        for name in ("Force Quit", "Wait"):
            with self.subTest(gtk_4_14=name):
                self.assertEqual(gates.close_dialog_point(older, self.up, HUNG_APP, name),
                                 gates.close_dialog_point(CLOSE_NODES, self.up, HUNG_APP, name))
        off = scene(layers=[{**CLOSE_LAYER, "rect": [900, 206, 720, 420]}])
        with self.assertRaises(gates.GateError):
            gates.close_dialog_point(CLOSE_NODES, off, HUNG_APP, "Wait")

    def test_wait_hides_the_dialog_and_leaves_the_app_stopped_and_mapped(self):
        self.assertEqual(gates.waited_problems(self.down, 7, "T"), [])
        self.assertTrue(gates.waited_problems(self.up, 7, "T"))
        for state in ("gone", "Z", "S"):  # Wait killed the app, or something resumed it
            self.assertTrue(gates.waited_problems(self.down, 7, state), state)
        self.assertTrue(gates.waited_problems(scene(), 7, "T"))

    def test_force_quit_ends_the_process_its_window_and_the_dialog(self):
        for state in ("gone", "Z"):
            self.assertEqual(gates.force_quit_problems(scene(), 7, state), [])
        for state in ("T", "S", "R"):  # the process outlived Force Quit
            self.assertTrue(gates.force_quit_problems(scene(), 7, state), state)
        self.assertTrue(gates.force_quit_problems(self.down, 7, "gone"))
        self.assertTrue(gates.force_quit_problems(scene(layers=[CLOSE_LAYER]), 7, "gone"))


class HungSession:
    """The gate's guest and pointer against a scripted session and clock:
    the dialog shows 5 s after motion over the stopped window, and again
    5 s after Wait."""
    def __init__(self, **faults):
        self.faults, self.now, self.process, self.due, self.calls = faults, 0.0, "S", None, []

    def sleep(self, seconds):
        self.now += seconds

    def scene(self):
        shown = self.faults.get("eager") or (self.due is not None and self.now >= self.due)
        if self.process == "gone":
            return scene(focused=None)
        return scene(focused=7, windows=[HUNG], layers=[BAR, CLOSE_LAYER] if shown else [BAR])

    def run(self, action, *args, timeout=40):
        self.sleep(0.2)
        self.calls.append((action, *args))
        if action == "gates-start":
            return {"fixture": {"app_id": HUNG_APP, "pid": 42}, "window": HUNG, "scene": self.scene()}
        if action == "gates-state":
            return {"fixtures": {}, "scene": self.scene()}
        if action == "gates-a11y":
            return {"nodes": self.faults.get("nodes", CLOSE_NODES), "scene": self.scene()}
        if args[1] == "stop":
            self.process = "T"
        elif args[1] == "retire":
            self.process = "gone"
        return {"pid": 42, "state": self.process}

    def cmd(self, name, **_):
        if name == "input-send-event" and self.process == "T" and self.due is None:
            self.due = self.now + 5

    def click(self, x, _y):
        if x > 640:  # Wait, the right-hand button
            self.due = self.now + 5
            if self.faults.get("wait_kills"):
                self.process = "gone"
        elif not self.faults.get("survives"):
            self.process = "gone"


class CloseDialogFlow(unittest.TestCase):
    def play(self, **faults):
        session, records = HungSession(**faults), {}
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(gates.time, "sleep", session.sleep), \
                mock.patch.object(gates.time, "monotonic", lambda: session.now):
            gate = gates.Gates(session, session, out, lambda name, ok, detail: records.update({name: (ok, detail)}),
                               read_ppm=None)
            gate.frame = mock.Mock()
            gate.gate("V-CLOSE-DIALOG", gate.close_dialog)
            saved = {path.name for path in Path(gate.evidence).iterdir()}
            frames = [call.args[0] for call in gate.frame.call_args_list]
        self.assertEqual(session.process, "gone")
        self.assertIn("retire", [call[2] for call in session.calls if call[0] == "gates-hang"])
        return (*records["V-CLOSE-DIALOG"], saved, frames)

    def test_a_hung_app_is_waited_for_then_force_quit(self):
        ok, detail, saved, frames = self.play()
        self.assertTrue(ok, detail)
        self.assertIn("close-dialog.json", saved)
        self.assertEqual(frames, ["close-dialog-wait", "close-dialog-force-quit"])

    def test_each_fault_fails_the_gate_and_still_retires_the_fixture(self):
        no_wait = [n for n in CLOSE_NODES if n["name"] != "Wait"]
        for faults, message in (({"eager": True}, "answers its pings"), ({"nodes": no_wait}, "Wait"),
                                ({"wait_kills": True}, "Wait"), ({"survives": True}, "Force Quit")):
            with self.subTest(faults=list(faults)):
                ok, detail, saved, _ = self.play(**faults)
                self.assertFalse(ok)
                self.assertIn(message, detail)
                self.assertIn("close-dialog.json", saved)


class MultiOutput(unittest.TestCase):
    def test_gnome_keeps_one_top_bar_on_the_primary_output(self):
        plugged = scene(outputs=[PRIMARY, SECOND])
        self.assertEqual(app.top_bar_problems(plugged, 2), [])
        self.assertEqual(app.top_bar_problems(scene(), 1), [])
        self.assertTrue(app.top_bar_problems(scene(), 2))
        self.assertTrue(app.top_bar_problems(scene(outputs=[PRIMARY, SECOND], layers=[]), 2))
        both = scene(outputs=[PRIMARY, SECOND], layers=[BAR, {"namespace": "tuna-panel", "rect": [1280, 0, 1024, 32]}])
        self.assertTrue(app.top_bar_problems(both, 2))
        moved = scene(outputs=[{**PRIMARY, "primary": False}, {**SECOND, "primary": True}])
        self.assertTrue(app.top_bar_problems(moved, 2))
        # A fullscreen window on the primary output hides the bar (layout.js),
        # as after unplugging the output a fullscreen window was on.
        self.assertEqual(app.top_bar_problems(scene(layers=[]), 1, fullscreen=True), [])
        self.assertTrue(app.top_bar_problems(scene(), 1, fullscreen=True))

    def test_placed_window_and_containment(self):
        fixture = {"app_id": "org.tuna.VmGates.nab.placed"}
        window = {"id": 9, "app_id": fixture["app_id"], "rect": SECOND["rect"]}
        self.assertEqual(app.placed_window(scene(windows=[window]), fixture), window)
        self.assertIsNone(app.placed_window(scene(), fixture))
        self.assertTrue(app.contains(PRIMARY["rect"], [0, 32, 1280, 768]))
        self.assertFalse(app.contains(PRIMARY["rect"], SECOND["rect"]))

    def test_every_app_integration_gate_is_defaulted_by_the_lane(self):
        self.assertEqual(set(app.GATES), {"V-XWAYLAND", "V-X11-RESIZE", "V-X11-DIALOG",
                                          "V-X11-CLIPBOARD", "V-X11-CAPTURE",
                                          "V-PICKER", "V-PICKER-LOCKED",
                                          "V-INTROSPECT-SCREEN", "V-MULTI-OUTPUT",
                                          "V-INTROSPECT-SANDBOX", "V-INTROSPECT-TRANSIENT",
                                          "V-INTROSPECT-PICK", "V-INTROSPECT-X11",
                                          "V-SERVICE-BOUNDARY", "V-PICKER-FLATPAK",
                                          "V-PICKER-TEARDOWN", "V-CAPTURE-LOCK", "V-CAPTURE-CAST-PIXELS",
                                          "V-CAPTURE-CAST-MONITOR",
                                          "V-CAPTURE-SCREENSHOT", "V-CAPTURE-SCREENSHOT-MULTI",
                                          "V-CAPTURE-SCREENSHOT-POINTER",
                                          "V-CAPTURE-SCREENCAST",
                                          "V-CAPTURE-PICK-COLOR",
                                          "V-WORKSPACES-SETTINGS", "V-MULTITASKING-SETTINGS-APPS-EDGES",
                                          "V-SETTINGS-APPS", "V-DEFAULT-HANDLERS",
                                          "V-REMOTE-LOCK", "V-REMOTE-KEYSYM",
                                          "V-REMOTE-TOUCH", "V-REMOTE-CLIPBOARD",
                                          "V-GLOBAL-SHORTCUTS",
                                          "V-SWITCH-MONITOR", "V-SCALE-MIXED", "V-BACKGROUND-OUTPUTS",
                                          "V-BACKGROUND-STOCK",
                                          "V-PICKER-OUTPUTS", "V-REMOVABLE-MEDIA", "V-MOUNT-HANDLER", "V-ENCRYPTED-MEDIA",
                                          "V-IME",
                                          "V-SHORTCUT-INHIBIT", "V-VIEWPORTER",
                                          "V-PROTOCOL-CLIENTS", "V-CLOUDDRIVE-MOUNT"})
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        self.assertEqual(lane.count("for gate in app_integration.GATES:"), 2)
        self.assertIn("for gate in DESKTOP_GATES:", lane)


class BusError(Exception):
    def __init__(self, name, message=""):
        super().__init__(message)
        self.name, self.message = name, message


class BoundaryBus:
    """The session bus, Tuna's service channel and the wl_display behind it,
    as tuna-vm-service-boundary sees them. Displays are real socket pairs."""

    def __init__(self, *, limit=32, held=2, reclaims=True, accepts=(), wrong_error=None, owned=()):
        self.limit, self.held, self.reclaims = limit, held, reclaims
        self.accepts, self.wrong_error, self.owned = accepts, wrong_error, owned
        self.peers, self.names = [], set()

    def fail(self, name):
        raise BusError(app.DBUS_ERROR + name, name)

    def call_sync(self, dest, path, iface, method, args, *_):
        if method == "RequestName":
            taken = args[0] in self.owned
            self.names.update(() if taken else {args[0]})
            return mock.Mock(unpack=lambda: (3 if taken else 1,))
        if method == "ReleaseName":
            return self.names.remove(args[0])
        if method in self.accepts:
            return None
        if method == "OpenWaylandConnection":
            self.fail(self.wrong_error or "InvalidArgs" if len(args[0]["window-tag"]) > 1024 else "Failed")
        if method == "OpenWaylandServiceConnection" and args[0] not in (1, 2, 3):
            self.fail(self.wrong_error or "InvalidArgs")
        return self.fail("AccessDenied")

    def reclaim(self):
        """Drop the peers whose client hung up."""
        for peer in list(self.peers):
            try:
                while peer.recv(64, socket.MSG_DONTWAIT):
                    pass
                gone = True
            except BlockingIOError:
                gone = False
            except ConnectionResetError:  # closed with the reply unread
                gone = True
            if gone:
                self.peers.remove(peer)
                peer.close()

    def call_with_unix_fd_list_sync(self, *_):
        if self.reclaims:
            self.reclaim()
        if len(self.peers) + self.held >= self.limit:
            self.fail("LimitsExceeded")
        ours, theirs = socket.socketpair()
        # The reply to the client's one wl_display.sync, ready in advance.
        ours.sendall(struct.pack("=IIIIII", 2, 12 << 16, 7, 1, (12 << 16) | 1, 2))
        self.peers.append(ours)
        return mock.Mock(unpack=lambda: (0,)), mock.Mock(get=lambda _: theirs.detach())


def boundary_client(bus, *arguments):
    """Run the guest's own tuna-vm-service-boundary against a fake bus."""
    glib = types.SimpleNamespace(Error=BusError, Variant=lambda _, value: value,
                                 VariantType=types.SimpleNamespace(new=str))
    gio = types.SimpleNamespace(
        bus_get_sync=lambda *_: bus, BusType=types.SimpleNamespace(SESSION=0),
        DBusCallFlags=types.SimpleNamespace(NONE=0),
        DBusError=types.SimpleNamespace(get_remote_error=lambda error: error.name))
    repository = types.SimpleNamespace(Gio=gio, GLib=glib)
    path = ROOT / "packaging/marlin/vm-lane/tuna-vm-service-boundary"
    clock = types.SimpleNamespace(now=0.0)

    def sleep(seconds):
        clock.now += seconds
    timer = types.SimpleNamespace(monotonic=lambda: clock.now, sleep=sleep)
    with mock.patch.dict(sys.modules, {"gi": types.SimpleNamespace(repository=repository),
                                       "gi.repository": repository, "time": timer}):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_service_boundary", str(path))
        module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(module)
    try:
        with mock.patch.object(module.os, "getuid", lambda: 1000):
            return json.loads(json.dumps(module.main(list(arguments))))
    finally:
        for peer in bus.peers:
            peer.close()


class ServiceBoundary(unittest.TestCase):
    NAMES = ("org.freedesktop.impl.portal.desktop.gnome", "org.gnome.Settings.GlobalShortcutsProvider",
             "org.gnome.Nautilus")

    @staticmethod
    def denied():
        return [{"name": name, "status": "passed", "denied": True, "reason": "",
                 "error_name": "org.freedesktop.DBus.Error.AccessDenied"} for name in app.DENIAL_CONTROLS]

    @staticmethod
    def forged(name, **change):
        return {"name": name, "acquired": False, "outcome": "refused", "status": "unmeasured", **change}

    def report(self, **change):
        cases = [{"name": name, "status": "passed", "reason": "", "completed": 1,
                  "error_name": error and f"org.freedesktop.DBus.Error.{error}"}
                 for name, error in app.BOUNDARY_CASES.items()]
        next(row for row in cases if row["name"] == "connection-bound")["opened"] = 29
        return {"uid": 1000, "baseline": self.denied(), "ordinary": {"ok": True, "completed": 2},
                "cases": cases, "forged": [self.forged(name) for name in self.NAMES], **change}

    def locked(self, controls=None, **change):
        controls = self.denied() if controls is None else controls
        return {"locked_before": True, "locked_after": True,
                "report": {"uid": 1000, "mode": "locked", "controls": controls}, **change}

    def problems(self, locked=None, **change):
        return app.boundary_problems(self.report(**change), self.locked() if locked is None else locked)

    def assert_problem(self, text, problems):
        self.assertTrue(any(text in problem for problem in problems), problems)

    def with_case(self, name, **change):
        return [{**row, **(change if row["name"] == name else {})} for row in self.report()["cases"]]

    def test_a_clean_report_passes(self):
        self.assertEqual(app.CONTROL_COUNT, 8)
        self.assertEqual(self.problems(), [])

    def test_an_accepted_missing_or_wrongly_refused_control_fails(self):
        for change in ({"denied": False}, {"status": "failed"}, {"status": "unmeasured"},
                       {"error_name": "org.freedesktop.DBus.Error.Failed"}):
            for index in range(app.CONTROL_COUNT):
                rows = self.denied()
                rows[index].update(change)
                with self.subTest(change=change, control=rows[index]["name"]):
                    self.assert_problem("baseline: " + rows[index]["name"], self.problems(baseline=rows))
                    self.assert_problem("locked: " + rows[index]["name"], self.problems(self.locked(rows)))
        self.assert_problem("7 of 8", self.problems(baseline=self.denied()[:-1]))
        self.assert_problem("8 of 8", self.problems(baseline=self.denied()[:-1] + self.denied()[:1]))

    def test_every_other_case_must_be_present_and_pass(self):
        for name, error in app.BOUNDARY_CASES.items():
            with self.subTest(case=name):
                rest = [row for row in self.report()["cases"] if row["name"] != name]
                self.assert_problem("boundary cases", self.problems(cases=rest))
                for status in ("failed", "unmeasured", None):
                    self.assert_problem(f"{name} {status}", self.problems(cases=self.with_case(name, status=status)))
                wrong = ({"error_name": "org.freedesktop.DBus.Error.AccessDenied"} if error else {"completed": 0})
                self.assert_problem(name, self.problems(cases=self.with_case(name, **wrong)))
        for opened in (0, 33, None):
            self.assert_problem("connections opened",
                                self.problems(cases=self.with_case("connection-bound", opened=opened)))

    def test_an_incomplete_locked_pass_fails(self):
        for locked in ({}, self.locked(locked_before=False), self.locked(locked_after=False),
                       self.locked([]), self.locked(self.denied()[:-1]), self.locked(report={})):
            with self.subTest(locked=locked):
                self.assertTrue(self.problems(locked))

    def test_a_missing_or_unrecorded_forged_name_fails(self):
        self.assertTrue(self.problems(forged=[self.forged(name) for name in self.NAMES[:2]]))
        self.assertTrue(self.problems(forged=[{"name": name} for name in self.NAMES]))

    def test_an_acquired_name_must_still_be_denied_every_control(self):
        def held(rows, status="passed"):
            return self.problems(forged=[
                self.forged(self.NAMES[0], acquired=True, outcome="acquired", status=status,
                            controls_while_owned=rows),
                *(self.forged(name) for name in self.NAMES[1:])])
        self.assertEqual(held(self.denied()), [])
        accepted = self.denied()
        accepted[0]["denied"] = False
        self.assert_problem("typed-portal", held(accepted))
        self.assert_problem("3 of 8", held(self.denied()[:3]))
        self.assert_problem("0 of 8", held(None))
        self.assertTrue(held(self.denied(), status="failed"))

    def test_a_name_not_acquired_is_never_a_pass(self):
        rows = [self.forged(name, status="passed") for name in self.NAMES]
        self.assertEqual(len(self.problems(forged=rows)), 3)
        self.assertIn(f"unmeasured (not acquired): {list(self.NAMES)}", app.boundary_detail(self.report()))

    def test_root_and_failed_display_sync_fail(self):
        self.assertTrue(self.problems(uid=0))
        self.assertTrue(self.problems(ordinary={"ok": False}))

    def client(self, **bus):
        return boundary_client(BoundaryBus(**bus))

    def test_the_guest_client_reports_what_the_gate_requires(self):
        locked = self.locked(report=boundary_client(BoundaryBus(), "locked"))
        self.assertEqual(set(locked["report"]), {"uid", "mode", "controls"})
        bus = BoundaryBus(owned=self.NAMES[:1])
        report = boundary_client(bus)
        self.assertEqual(app.boundary_problems(report, locked), [])
        self.assertEqual([row["status"] for row in report["forged"]], ["unmeasured", "passed", "passed"])
        self.assertEqual(next(row["opened"] for row in report["cases"] if row["name"] == "connection-bound"), 30)
        self.assertEqual(bus.names, set())

    def test_the_guest_client_closes_every_display(self):
        for fault in ({}, {"limit": 99}, {"reclaims": False}):
            bus = BoundaryBus(**fault)
            boundary = mock.Mock(wraps=bus)
            boundary.peers = []
            boundary_client(boundary)
            bus.reclaim()
            with self.subTest(fault=fault):
                self.assertEqual(bus.peers, [])

    def test_the_guest_client_reports_a_faulty_boundary(self):
        for fault, text in (({"limit": 99}, "connection-bound failed: connection 33 opened"),
                            ({"held": 32}, "connection-bound unmeasured"),
                            ({"reclaims": False}, "slot-release failed"),
                            ({"wrong_error": "AccessDenied"}, "typed-0 failed"),
                            ({"wrong_error": "Failed"}, "tag-1025 failed"),
                            ({"wrong_error": "NoReply"}, "typed-4 unmeasured"),
                            ({"accepts": ("GetWindows",)}, "baseline: introspect-windows was not denied"),
                            ({"accepts": ("CreateSession",)}, f"holding {self.NAMES[0]}: remote-desktop-session")):
            with self.subTest(fault=fault):
                self.assert_problem(text, app.boundary_problems(self.client(**fault), self.locked()))

    def lane(self, **faults):
        """run_service_boundary against a guest with one session lock."""
        session = {"locked": False, "log": []}

        def run(_, action, *args, timeout=60):
            session["log"].append(action)
            if action in faults:
                return faults[action](session)
            if action in ("lock-session", "unlock-session"):
                session["locked"] = action == "lock-session"
            return {"app-scene": {"locked": session["locked"]}, "app-service-boundary": self.report(),
                    "app-service-boundary-locked": self.locked()["report"]}.get(action, {})
        clock = types.SimpleNamespace(now=0.0)

        def sleep(seconds):
            clock.now += seconds
        timer = types.SimpleNamespace(monotonic=lambda: clock.now, sleep=sleep, time=lambda: clock.now)
        with tempfile.TemporaryDirectory() as out, mock.patch.object(app, "time", timer), \
                mock.patch.object(app.Lane, "app", run):
            problems, _ = app.Lane(None, lambda: None, out, None, None).run_service_boundary()
            session["saved"] = sorted(path.name for path in Path(out, "app-integration").iterdir())
        return problems, session

    def test_the_lane_runs_the_controls_locked_and_unlocks(self):
        problems, session = self.lane()
        self.assertEqual(problems, [])
        self.assertEqual(session["log"], ["app-service-boundary", "lock-session", "app-scene",
                                          "app-service-boundary-locked", "app-scene", "unlock-session", "app-scene"])
        self.assertEqual(session["saved"], ["service-boundary-locked.json", "service-boundary.json"])

    def test_the_lane_unlocks_after_a_failure_and_reports_a_failed_cleanup(self):
        def broken(_):
            raise app.AppError("guest gone")

        def unlocks_early(session):
            session["locked"] = False
            return self.locked()["report"]
        for action, fault, text in (
                ("app-service-boundary-locked", broken, "guest gone"),
                ("app-service-boundary-locked", unlocks_early, "not locked before and after"),
                ("lock-session", lambda _: {}, "session never locked"),
                ("lock-session", broken, "guest gone"),
                ("unlock-session", broken, "unlock cleanup: guest gone"),
                ("unlock-session", lambda _: {}, "unlock cleanup: session never unlocked")):
            with self.subTest(action=action, text=text):
                problems, session = self.lane(**{action: fault})
                self.assert_problem(text, problems)
                self.assertIn("unlock-session", session["log"])
                self.assertIn("service-boundary-locked.json", session["saved"])


class FakeAgent:
    def __init__(self, replies):
        self.replies, self.calls = replies, []

    def run(self, action, *args, timeout=30):
        self.calls.append((action, args))
        reply = self.replies.get(action, {})
        return reply(*args) if callable(reply) else reply


class Run(unittest.TestCase):
    def run_gates(self, replies):
        records = {}
        agent = FakeAgent({"gates-settings": {"cursor-size": "24", "locate-pointer": "false"},
                           "gates-stop": {"confirmed": True}, **replies})
        with tempfile.TemporaryDirectory() as out:
            try:
                gates.run(None, agent, out, lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                          read_ppm=None)
                error = None
            except RuntimeError as raised:
                error = raised
            steps = json.loads(Path(out, "desktop-gates", "steps.json").read_text())
        return records, agent, error, steps

    def test_a_failed_fixture_start_fails_every_gate_and_still_cleans_up(self):
        records, agent, error, steps = self.run_gates({"gates-start": {"gates_error": "RuntimeError: no map"}})
        self.assertIsNone(error)
        self.assertEqual(set(records), set(gates.GATES))
        self.assertTrue(all(not ok and "no map" in detail for ok, detail in records.values()))
        actions = [action for action, _ in agent.calls]
        self.assertEqual(actions[-2:], ["gates-settings", "gates-stop"])
        self.assertEqual(agent.calls[-2][1], ("set", "24", "false"))
        self.assertTrue(steps)

    def test_unconfirmed_cleanup_raises_after_recording(self):
        records, _, error, _ = self.run_gates({"gates-start": {"gates_error": "RuntimeError: no map"},
                                               "gates-stop": {"gates_error": "RuntimeError: windows remain"}})
        self.assertIn("windows remain", str(error))
        self.assertEqual(set(records), set(gates.GATES))


def guest_scope(*names):
    """Functions of the guest probe, run against a scripted state file."""
    source = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates"
    tree = ast.parse(source.read_text())
    body = [node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name in names]
    scope = {"json": json, "time": time, "SCENE_KEYS": ("cursor", "window_lifecycle", "minimized"),
             "fixtures": lambda key: {}}
    exec(compile(ast.Module(body=body, type_ignores=[]), str(source), "exec"), scope)
    return scope


class Scripted:
    """A state file whose successive reads are the given snapshots (the last repeats)."""
    def __init__(self, snapshots):
        self.snapshots = [json.dumps(s) for s in snapshots]

    def read_text(self):
        return self.snapshots.pop(0) if len(self.snapshots) > 1 else self.snapshots[0]


class GuestWatch(unittest.TestCase):
    def life(self, minimizing=(), restoring=(), history=()):
        return {"window_lifecycle": {"minimizing": list(minimizing), "restoring": list(restoring),
                                     "history": list(history)}}

    def watch(self, snapshots, effect, target=7):
        scope = guest_scope("in_flight", "watch")
        scope["SCENE"] = Scripted(snapshots)
        started = time.monotonic()
        result = scope["watch"]("k", effect, target, 3)
        return result, time.monotonic() - started

    def test_minimize_frames_are_collected_until_this_run_completes(self):
        old = {"window": 7, "effect": "minimize", "outcome": "completed", "at_ms": 500}
        frame = lambda alpha: {"window": 7, "alpha": alpha, "icon": [1, 2, 3, 4]}
        snapshots = [self.life(history=[old]), self.life(history=[old]),
                     self.life([frame(0.8)], history=[old]), self.life([frame(0.8)], history=[old]),
                     self.life([frame(0.3), {"window": 8, "alpha": 0.5}], history=[old]),
                     self.life(history=[old, {"window": 7, "effect": "minimize", "outcome": "completed",
                                              "at_ms": 900}])]
        result, elapsed = self.watch(snapshots, "minimize")
        self.assertLess(elapsed, 2)
        self.assertEqual([s["alpha"] for s in result["samples"]], [0.8, 0.3])
        self.assertEqual(result["baseline_at_ms"], 500)

    def test_an_earlier_completed_minimize_does_not_end_the_watch(self):
        old = {"window": 7, "effect": "minimize", "outcome": "completed", "at_ms": 500}
        result, elapsed = self.watch([self.life(history=[old])], "minimize")
        self.assertGreaterEqual(elapsed, 3)
        self.assertEqual(result["samples"], [])

    def test_restore_ends_when_its_frames_stop(self):
        run = lambda ms: {"window": 7, "elapsed_ms": ms, "duration_ms": 400}
        result, elapsed = self.watch([self.life(), self.life(restoring=[run(16)]),
                                      self.life(restoring=[run(33)]), self.life()], "unminimize")
        self.assertLess(elapsed, 2)
        self.assertEqual([s["elapsed_ms"] for s in result["samples"]], [16, 33])

    def test_locate_ends_after_one_new_ripple_finishes(self):
        locate = lambda count, active, frames: {"cursor": {"locate_pointer": {
            "count": count, "active": active, "frames": frames, "at": [5, 6] if active else None}}}
        result, elapsed = self.watch([locate(2, False, 10), locate(3, True, 11), locate(3, True, 12),
                                      locate(3, False, 13)], "locate", 0)
        self.assertLess(elapsed, 2)
        self.assertEqual(result["baseline_locate_count"], 2)
        self.assertEqual([s["frames"] for s in result["samples"]], [11, 12])
        with self.assertRaises(ValueError):
            self.watch([locate(2, False, 10)], "maximize")

    def test_a_requested_minimize_is_sent_by_the_armed_watch(self):
        # The guest agent runs one action at a time, so the watch itself sends
        # the main fixture's own minimize request (SIGUSR1) once armed.
        scope = guest_scope("in_flight", "watch")
        sent = []
        scope["os"] = type("Os", (), {"kill": staticmethod(lambda pid, sig: sent.append((pid, sig)))})
        scope["signal"] = type("Signal", (), {"SIGUSR1": 10})
        scope["fixtures"] = lambda key: {"main": {"pid": 4242, "alive": True}}
        done = {"window": 7, "effect": "minimize", "outcome": "completed", "at_ms": 900}
        scope["SCENE"] = Scripted([self.life(), self.life([{"window": 7, "alpha": 0.5, "icon": [1, 2, 3, 4]}]),
                                   self.life(history=[done])])
        result = scope["watch"]("k", "minimize", 7, 3, "main")
        self.assertEqual(sent, [(4242, 10)])
        self.assertEqual(len(result["samples"]), 1)
        for args in (("unminimize", 7, 3, "main"), ("minimize", 7, 3, "bystander")):
            with self.assertRaises(ValueError):
                scope["watch"]("k", *args)
        scope["fixtures"] = lambda key: {"main": {"pid": 4242, "alive": False}}
        with self.assertRaises(RuntimeError):
            scope["watch"]("k", "minimize", 7, 3, "main")
        self.assertEqual(len(sent), 1)


def load_guest():
    path = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates"
    loader = importlib.machinery.SourceFileLoader("tuna_vm_desktop_gates_guest", str(path))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    owner = pwd.getpwuid(os.getuid())
    with mock.patch.object(pwd, "getpwnam", return_value=owner):  # the guest's session user is VM-only
        loader.exec_module(module)
    return module


# runuser's part (util-linux su-common.c): it stops itself while its child is
# stopped, and once resumed continues the child and reaps it.
LAUNCHER = """
import os, signal, subprocess, sys
child = subprocess.Popen([sys.executable, "-c", sys.argv[1], *sys.argv[2:]])
while True:
    _, status = os.waitpid(child.pid, os.WUNTRACED)
    if not os.WIFSTOPPED(status):
        break
    os.kill(os.getpid(), signal.SIGSTOP)
    os.kill(child.pid, signal.SIGCONT)
"""
CLIENT = """
import json, os, sys, time
fd = os.open(sys.argv[1] + ".tmp", os.O_WRONLY | os.O_CREAT, 0o600)
os.write(fd, json.dumps({"pid": os.getpid(), "role": "hung"}).encode())
os.rename(sys.argv[1] + ".tmp", sys.argv[1])
time.sleep(60)
"""


class GuestHang(unittest.TestCase):
    KEY = "ab" * 16

    def setUp(self):
        self.guest = load_guest()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.guest.RUNTIME = Path(directory.name)
        self.guest.scene = lambda: {"windows": []}
        self.path = self.guest.state_path("hung", self.KEY)

    def launch(self):
        launcher = subprocess.Popen([sys.executable, "-c", LAUNCHER, CLIENT, str(self.path),
                                     "--window", "hung", self.KEY])
        reaper = threading.Thread(target=launcher.wait, daemon=True)  # as init reaps runuser
        reaper.start()
        self.addCleanup(reaper.join, 5)
        self.addCleanup(launcher.kill)
        self.guest.wait_for(self.path.exists, 10, "the client never started")
        pid = json.loads(self.path.read_text())["pid"]
        self.addCleanup(self.kill, pid)
        return launcher, pid

    @staticmethod
    def kill(pid):
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signal.SIGKILL)

    def test_stop_holds_the_fixture_and_retire_ends_it_and_its_launcher(self):
        launcher, pid = self.launch()
        self.assertEqual(self.guest.hang(self.KEY, "stop"), {"pid": pid, "state": "T"})
        self.assertEqual(self.guest.hang(self.KEY, "status"), {"pid": pid, "state": "T"})
        self.guest.wait_for(lambda: self.guest.process_state(launcher.pid) == "T", 5, "the launcher never stopped")
        self.guest.hang(self.KEY, "retire")
        self.assertFalse(Path(f"/proc/{pid}").exists())
        self.assertFalse(self.path.exists())
        self.guest.hang(self.KEY, "retire")  # nothing left: still fine

    def test_a_force_quit_fixture_is_a_zombie_until_its_stopped_launcher_is_resumed(self):
        launcher, pid = self.launch()
        self.guest.hang(self.KEY, "stop")
        self.guest.wait_for(lambda: self.guest.process_state(launcher.pid) == "T", 5, "the launcher never stopped")
        os.kill(pid, signal.SIGKILL)
        self.guest.wait_for(lambda: self.guest.hang(self.KEY, "status")["state"] == "Z", 5, "not a zombie")
        self.guest.hang(self.KEY, "retire")
        self.assertFalse(Path(f"/proc/{pid}").exists())

    def test_gates_stop_retires_a_stopped_fixture(self):
        _, pid = self.launch()
        self.guest.hang(self.KEY, "stop")
        for name, reply in (("tray", "stopped"), ("notify", "stopped"), ("apps", "removed")):
            setattr(self.guest, name, lambda *_, reply=reply: {reply: []})
        self.guest.sound_release = lambda key: {"errors": []}
        self.guest.portal_dir = lambda key: self.guest.RUNTIME / "absent"
        result = self.guest.stop(self.KEY)
        self.assertEqual(result["stopped"], [pid])
        self.assertFalse(Path(f"/proc/{pid}").exists())

    def test_only_this_nonces_live_hung_fixture_is_signalled(self):
        with mock.patch.object(self.guest.os, "kill") as kill:
            with self.assertRaises(RuntimeError):
                self.guest.hang(self.KEY, "stop")  # no fixture
            with self.assertRaises(ValueError):
                self.guest.hang(self.KEY, "kill")
            # A state file naming a process that is not the fixture (this one).
            self.path.write_text(json.dumps({"pid": os.getpid()}))
            self.path.chmod(0o600)
            with self.assertRaises(RuntimeError):
                self.guest.hang(self.KEY, "stop")
            self.assertEqual(self.guest.hang(self.KEY, "status")["state"], "gone")
            kill.assert_not_called()

    def test_a_process_that_vanishes_mid_read_is_gone(self):
        for error in (FileNotFoundError, ProcessLookupError):
            with mock.patch.object(self.guest.pathlib.Path, "read_bytes", side_effect=error):
                self.assertIsNone(self.guest.process_state(os.getpid()))


class GuestPortalDispatch(unittest.TestCase):
    def test_portal_session_is_a_standalone_command(self):
        guest = load_guest()
        calls = []
        guest.portal_session = lambda op, arg=None: calls.append((op, arg)) or {"activatable": True}
        out = io.StringIO()
        old = sys.argv
        sys.argv = ["gates", "--portal-session", "activatable"]
        try:
            with contextlib.redirect_stdout(out):
                guest.main()  # falling through would hit the root check and raise
        finally:
            sys.argv = old
        self.assertEqual(calls, [("activatable", None)])
        self.assertEqual(json.loads(out.getvalue()), {"activatable": True})

    def test_stop_leaves_portal_alone_when_the_gate_never_ran(self):
        guest = load_guest()
        with tempfile.TemporaryDirectory() as tmp:
            guest.portal_dir = lambda key: Path(tmp) / f"absent-{key}"
            seen = []
            guest.fixtures = lambda key: {}
            guest.tray = lambda a, k: {"stopped": []}
            guest.notify = lambda a, k: {"stopped": []}
            guest.apps = lambda a, k: {"removed": []}
            guest.portal = lambda a, k: seen.append(a) or {"stopped": []}
            guest.scene = lambda: {"windows": [{"id": 1, "app_id": guest.PORTAL_HELPER_NAME}]}
            guest.wait_for = lambda cond, timeout, msg: self.assertTrue(cond())
            self.assertTrue(guest.stop("abc")["confirmed"])
            self.assertEqual(seen, [])


class GuestPortalServer(unittest.TestCase):
    def probe(self, address, mode):
        import http.client
        import threading
        guest = load_guest()
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "mode").write_text(mode)
            srv = guest.portal_http_server(Path(tmp), address)
            threading.Thread(target=srv.serve_forever, daemon=True).start()
            try:
                port = srv.server_address[1]
                conn = http.client.HTTPConnection(address, port, timeout=5)
                conn.request("GET", "/nm-check")
                resp = conn.getresponse()
                resp.read()
                return guest, port, resp.status, resp.getheader("Location")
            finally:
                srv.shutdown()
                srv.server_close()

    def test_portal_mode_redirects_to_the_bound_address(self):
        for address in ("127.0.0.1", "127.0.0.2"):
            guest, port, status, location = self.probe(address, "portal")
            self.assertEqual(status, 302)
            self.assertEqual(location, f"http://{address}:{port}/portal")
            self.assertEqual(guest.portal_urls(address, port)[0], f"http://{address}:{port}/nm-check")

    def test_online_mode_answers_200(self):
        self.assertEqual(self.probe("127.0.0.1", "online")[2], 200)


EMULATOR = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-bt-emulator"


def load_script(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    with mock.patch("pwd.getpwnam"):  # the image's tuna-test account
        loader.exec_module(module)
    return module


class BluetoothEmulator(unittest.TestCase):
    """The /dev/vhci controller's answers, against the kernel's minimum reply lengths."""

    def setUp(self):
        self.emulator = load_script("tuna_vm_bt_emulator", EMULATOR)

    def command(self, opcode, params=b""):
        return self.emulator.replies(struct.pack("<BHB", 1, opcode, len(params)) + params)

    def complete(self, opcode, params=b""):
        (event,) = self.command(opcode, params)
        kind, code, length, ncmd, echoed = struct.unpack("<BBBBH", event[:6])
        self.assertEqual((kind, code, length, ncmd, echoed), (4, 0x0E, len(event) - 3, 1, opcode))
        self.assertEqual(event[6], 0, "status is success")
        return event[6:]

    def test_init_reads_have_the_lengths_the_kernel_requires(self):
        for opcode, length in ((0x0C03, 1), (0x1001, 9), (0x1002, 65), (0x1003, 9), (0x1004, 11), (0x1005, 8),
                               (0x1009, 7), (0x0C14, 249), (0x0C23, 4), (0x0C25, 3), (0x0C38, 2), (0x0C39, 5),
                               (0x0C01, 1), (0x0C1A, 1)):
            with self.subTest(hex(opcode)):
                self.assertEqual(len(self.complete(opcode)), length)

    def test_it_is_a_br_edr_controller_with_an_address(self):
        self.assertTrue(any(self.complete(0x1009)[1:]), "a zero address leaves the adapter unconfigured")
        features = self.complete(0x1003)[1:]
        self.assertFalse(features[4] & 0x40, "no LE, so the kernel sends no LE commands")
        self.assertFalse(features[4] & 0x20, "BR/EDR")

    def test_a_scan_is_acknowledged_and_completes(self):
        status, done = self.command(0x0401, bytes(5))
        self.assertEqual(status, struct.pack("<BBBBBH", 4, 0x0F, 4, 0, 1, 0x0401))
        self.assertEqual(done, bytes((4, 0x01, 1, 0)))

    def test_anything_but_a_command_is_ignored(self):
        self.assertEqual(self.emulator.replies(bytes((0xFF, 0, 0, 0))), [])
        self.assertEqual(self.emulator.replies(bytes((2, 0, 0))), [])
        self.assertEqual(self.emulator.replies(b""), [])


class BluetoothGuest(unittest.TestCase):
    """The guest's gates-bluetooth actions, with the kernel and its commands stubbed."""

    def setUp(self):
        self.guest = load_script("tuna_vm_guest_bluetooth", ROOT / "packaging" / "marlin" / "vm-lane"
                                 / "tuna-vm-desktop-gates")
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.saved, self.vhci, self.modules = root / "saved.json", root / "vhci", root / "module"
        self.modules.mkdir()
        self.vhci.touch()  # kmod's static node is there before the module is
        self.ran, self.closed = [], []
        self.adapter, self.running, self.service, self.blocked = False, False, "inactive", False
        self.no_module = self.no_adapter = self.never_exposed = self.no_hwsim = False
        self.failing = ()  # command prefixes that exit 1 and change nothing
        self.canceled = 0  # stops of BlueZ that a client's start cancels
        self.clock = 0.0

        def command(*cmd, timeout=10):
            self.ran.append(cmd)
            if cmd == ("systemctl", "stop", "bluetooth.service") and self.canceled:
                self.canceled -= 1
                return 1, "Job for bluetooth.service canceled."
            if any(cmd[:len(prefix)] == prefix for prefix in self.failing):
                return 1, f"{cmd[0]}: refused"
            if cmd[0] == "modprobe" and cmd[1] == "-r":
                (self.modules / cmd[2]).rmdir()
            elif cmd[0] == "modprobe":
                if (self.no_module and cmd[1] == "hci_vhci") or (self.no_hwsim and cmd[1] == "mac80211_hwsim"):
                    return 1, f"modprobe: FATAL: Module {cmd[1]} not found"
                (self.modules / cmd[1]).mkdir()
            elif cmd[:2] == ("systemctl", "show"):
                return 0, "loaded" if self.running else "not-found"
            elif cmd[0] == "systemd-run":
                if not (self.modules / "hci_vhci").is_dir():
                    (self.modules / "hci_vhci").mkdir()  # opening the node loads it
                self.running = True
                self.adapter = not self.no_adapter
            elif cmd[:2] == ("systemctl", "is-active"):
                return (0 if self.service == "active" else 3), self.service
            elif cmd[:2] == ("systemctl", "restart"):
                self.service = "active"
            elif cmd[:2] == ("systemctl", "stop") and cmd[2] == "bluetooth.service":
                self.service = "inactive"
            elif cmd[:2] == ("systemctl", "stop"):
                self.running = self.adapter = False
            elif cmd[:3] == ("rfkill", "unblock", "bluetooth"):
                self.blocked = False
            return 0, ""

        def reading():
            exposed = self.adapter and not self.never_exposed
            return {"adapters": {"/org/bluez/hci0": True} if exposed else {},
                    "rfkill": [{"name": "hci0", "soft": self.blocked, "hard": False}] if self.adapter else [],
                    "wlan": [{"name": "phy0", "soft": False, "hard": False}]
                    if (self.modules / "mac80211_hwsim").is_dir() else []}

        def advance(seconds):
            self.clock += seconds

        patches = {
            "VHCI": self.vhci, "SYS_MODULE": self.modules, "bluetooth_saved": lambda key: self.saved, "bt_command": command,
            "bt_adapters": lambda: ["hci0"] if self.adapter else [], "bluetooth_reading": reading,
            "journal_lines": lambda since, *match, **_: [f"journal of {match[0]}"],
            "managed_objects_of_bluez": lambda: {"owned": True},
            "close_unit_settings": self.closed.append, "start_unit_settings": lambda key, *panel: {"panel": panel},
        }
        for name, value in patches.items():
            patcher = mock.patch.object(self.guest, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        for patcher in (mock.patch.object(self.guest.time, "monotonic", lambda: self.clock),
                        mock.patch.object(self.guest.time, "sleep", advance)):
            patcher.start()
            self.addCleanup(patcher.stop)

    def test_start_brings_up_one_powered_adapter_then_release_removes_it(self):
        started = self.guest.bluetooth("start", "k")
        self.assertIs(started["ok"], True, started)
        self.assertEqual(started["reading"]["adapters"], {"/org/bluez/hci0": True})
        order = [cmd[:2] for cmd in self.ran]
        self.assertLess(order.index(("systemd-run", "--quiet")), order.index(("systemctl", "restart")),
                        "bluetoothd restarts with the adapter there, so the shell sees it")
        self.blocked = True
        released = self.guest.bluetooth("release", "k")
        self.assertEqual(released, {"released": True, "adapters_left": [], "errors": []})
        self.assertEqual((self.running, self.adapter, self.blocked, self.service), (False, False, False, "inactive"))
        self.assertEqual(self.loaded(), [], "the modules we loaded are unloaded")
        self.assertFalse(self.saved.exists())
        self.assertEqual(self.closed, ["k"])

    def loaded(self):
        return sorted(path.name for path in self.modules.iterdir())

    def test_a_second_unblocked_rfkill_switch_keeps_airplane_mode_off(self):
        started = self.guest.bluetooth("start", "k")
        self.assertEqual(started["reading"]["wlan"], [{"name": "phy0", "soft": False, "hard": False}])
        self.assertIn(("modprobe", "mac80211_hwsim", "radios=1"), self.ran)
        self.assertIn(("rfkill", "unblock", "wlan"), self.ran)

    def test_release_keeps_a_service_and_modules_that_were_there_before(self):
        for name in ("hci_vhci", "mac80211_hwsim"):
            (self.modules / name).mkdir()
        self.service = "active"
        self.guest.bluetooth("start", "k")
        self.assertEqual(self.guest.bluetooth("release", "k")["errors"], [])
        self.assertEqual(self.service, "active")
        self.assertEqual(self.loaded(), ["hci_vhci", "mac80211_hwsim"])

    def test_every_failed_cleanup_command_is_reported_and_can_be_retried(self):
        for prefix in (("rfkill", "unblock", "bluetooth"), ("systemctl", "stop", "tuna-vm-btvhci-k.service"),
                       ("systemctl", "stop", "bluetooth.service"), ("modprobe", "-r", "hci_vhci"),
                       ("modprobe", "-r", "mac80211_hwsim")):
            with self.subTest(prefix):
                self.assertIs(self.guest.bluetooth("start", "k")["ok"], True)
                self.failing = (prefix,)
                released = self.guest.bluetooth("release", "k")
                self.assertTrue(any(f"{prefix[0]}: refused" in error for error in released["errors"]), released)
                self.assertTrue(self.saved.exists(), "gates-stop can try again")
                self.failing = ()
                self.assertEqual(self.guest.bluetooth("release", "k")["errors"], [])
                self.assertEqual((self.loaded(), self.saved.exists()), ([], False))

    def test_a_stop_of_bluez_that_a_client_cancels_is_tried_once_more(self):
        for canceled, errors in ((1, 0), (2, 1)):
            with self.subTest(canceled):
                self.assertIs(self.guest.bluetooth("start", "k")["ok"], True)
                self.canceled = canceled
                self.assertEqual(len(self.guest.bluetooth("release", "k")["errors"]), errors)
                self.assertEqual(self.service, "active" if errors else "inactive")

    def test_a_missing_adapter_is_reported_with_its_logs_and_still_released(self):
        for flag, message in (("no_module", "hci_vhci did not load"),
                              ("no_hwsim", "mac80211_hwsim did not load"), ("no_adapter", "no hci adapter appeared"),
                              ("never_exposed", "BlueZ never exposed a powered adapter")):
            with self.subTest(flag):
                setattr(self, flag, True)
                started = self.guest.bluetooth("start", "k")
                self.assertIs(started["ok"], False)
                self.assertIn(message, started["error"])
                logs = started["diagnostics"]
                self.assertEqual(logs["kernel"], ["journal of _TRANSPORT=kernel"])
                self.assertTrue(logs["emulator"])
                if flag == "no_module":
                    self.assertIn("not found", logs["modprobe"])
                released = self.guest.bluetooth("release", "k")
                self.assertEqual((released["adapters_left"], released["errors"]), ([], []))
                self.assertEqual(self.loaded(), [])
                self.assertFalse(self.running)
                setattr(self, flag, False)

    def test_an_adapter_already_present_is_refused_and_left_alone(self):
        self.adapter = True
        with self.assertRaisesRegex(RuntimeError, "already present"):
            self.guest.bluetooth("start", "k")
        self.assertEqual(self.guest.bluetooth("release", "k")["released"], True)
        self.assertEqual(self.ran, [])

    def test_the_other_actions(self):
        self.assertEqual(self.guest.bluetooth("settings", "k"), {"panel": ("bluetooth",)})
        self.assertEqual(self.guest.bluetooth("read", "k"), {"adapters": {}, "rfkill": [], "wlan": []})
        with self.assertRaises(ValueError):
            self.guest.bluetooth("other", "k")

    def stop_key(self):
        """gates-stop with every other fixture stubbed; returns what ran."""
        retired = []
        others = {"clock_step": lambda *_: None, "fixtures": lambda key: {}, "tray": lambda *_: {"stopped": []},
                  "notify": lambda *_: {"stopped": []}, "portal_dir": lambda key: self.modules / "none",
                  "sound_release": lambda key: {"errors": []}, "search": lambda *_: [],
                  "apps": lambda *_: {"removed": []}, "wallpaper": lambda *_: retired.append("wallpaper"),
                  "settings_log": lambda key: self.modules / "none", "scene": lambda: {"windows": []}}
        with mock.patch.multiple(self.guest, **others):
            try:
                return self.guest.stop("k")
            finally:
                self.assertEqual(retired, ["wallpaper"], "the other fixtures are retired first")

    def test_gates_stop_removes_the_adapter_of_a_gate_that_died(self):
        self.guest.bluetooth("start", "k")
        self.assertIs(self.stop_key()["confirmed"], True)
        self.assertEqual((self.adapter, self.loaded(), self.saved.exists()), (False, [], False))

    def test_gates_stop_fails_when_bluetooth_is_left_behind(self):
        for prefix, message in ((("systemctl", "stop", "tuna-vm-btvhci-k.service"), "hci0"),
                                (("modprobe", "-r", "mac80211_hwsim"), "modprobe: refused")):
            with self.subTest(prefix):
                self.failing = ()
                self.guest.bluetooth("release", "k")
                self.guest.bluetooth("start", "k")
                self.failing = (prefix,)
                with self.assertRaisesRegex(RuntimeError, f"Bluetooth not released.*{message}"):
                    self.stop_key()


if __name__ == "__main__":
    unittest.main()
