"""Harness logic of the installed shell gates (scripts/lib/vm_shell_gates.py):
V-OVERVIEW-PICKER, V-APP-GRID, V-OVERVIEW-FOCUS, V-NOTIFY, V-NOTIFY-DND,
V-CAPTIVE-PORTAL, V-SOUND-FEEDBACK, V-SOUND-PROFILE, V-SOUND-BALANCE, V-SETTINGS-NETWORK, V-TILING-KEYS,
V-WORKSPACE-KEYS, V-TOUCHPAD-SWIPE, V-WINDOW-MOVE-RESIZE, V-ACCENT-COLOR and V-A11Y-TREE.

The observations are checked on data shaped like the first real marlin-vm
run's (run 43788586136: GNOME_SHELL_SLOWDOWN_FACTOR 0.8, GTK's nested double
AT-SPI exposure, the lifecycle's own windows on workspace 0). The gates then
run end to end against a fake session (World) that follows the compositor's
rules (crates/compositor tests: super_arrows_drive_layouts_and_consume,
super_page_keys_switch_and_shift_moves_focused, dragging_to_an_edge_shows_
gnomes_tile_preview, thumbnails_strip_matches_gnome_51) and the shell's (the
nested proofs' banner queue, Do Not Disturb, date-menu groups and app grid),
once whole and once per broken behaviour each gate must catch. No guest, GTK
or framebuffer qualification: the marlin-vm lane proves the gates.
"""
import ast
import importlib.machinery
import importlib.util
import inspect
import json
import pathlib
import subprocess
import sys
import struct
import tempfile
import threading
import time
import types
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_shell_gates as shell  # noqa: E402

PRIMARY = {"name": "Virtual-1", "primary": True, "rect": [0, 0, 1280, 800]}
BAR = {"namespace": "tuna-panel", "rect": [0, 0, 1280, 32]}
WORK = [0, 32, 1280, 768]
# The lifecycle's own windows as the first real run's snapshot listed them.
LIFECYCLE = [(1, "org.gnome.DiskUtility", [190, 116, 900, 600]), (2, "org.gnome.SystemMonitor", [240, 56, 800, 720]),
             (3, "org.gnome.Nautilus", [195, 141, 890, 550]), (4, "org.tuna.VmInput", [300, 200, 400, 300])]


def golden(stage):
    return (shell.GOLDEN / shell.STAGES[stage][0]).read_text()


def nodes_from(text, extra=()):
    """AT-SPI nodes as the guest dump reports them, from golden lines."""
    nodes, frame = [], None
    for line in text.splitlines():
        role, name = line.split(": ", 1)
        if role == "frame":
            frame = name
        nodes.append({"role": "button" if role == "push button" else role, "name": name, "toplevel": frame,
                      "checked": False, "focused": False, "description": "", "extents": [0, 0, 20, 20]})
    return nodes + list(extra)


# ---- observations ----------------------------------------------------------

class A11y(unittest.TestCase):
    def test_the_goldens_themselves_pass(self):
        for stage in shell.STAGES:
            with self.subTest(stage):
                self.assertEqual(shell.a11y_problems(stage, nodes_from(golden(stage))), [])

    def test_normalisation_is_the_golden_tools(self):
        loader = importlib.machinery.SourceFileLoader("golden_tool", str(ROOT / "scripts" / "tuna-a11y-golden"))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        tool = importlib.util.module_from_spec(spec)
        loader.exec_module(tool)
        for name in ("12", "Thursday October 1 2026", "Date and Time", "3 notifications, collapsed"):
            self.assertEqual(shell.stable(name), tool.stable(name), name)
        for role in ("button", "push button", "toggle button", "menu"):
            self.assertEqual(shell.canonical_role(role), tool.role(role), role)

    def test_gtk_double_exposure_counts_once(self):
        # Real data: GTK's MenuButton showed the tray item as `button` then `toggle button`;
        # the same control exposed twice in a row with one role reads once.
        nodes = nodes_from(golden("panel"))
        doubled = []
        for node in nodes:
            doubled.append(node)
            if node["name"] == "Activities":
                doubled.append(dict(node))
        self.assertEqual(shell.a11y_problems("panel", doubled), [])

    def test_hardware_tiles_are_whole_or_absent(self):
        nodes = nodes_from(golden("quick-settings"))
        no_bluetooth = [n for n in nodes if not n["name"].startswith("Bluetooth")]
        self.assertEqual(shell.a11y_problems("quick-settings", no_bluetooth), [])
        no_audio = [n for n in nodes if n["name"] not in ("Mute", "Volume", "Open sound output menu")]
        self.assertEqual(shell.a11y_problems("quick-settings", no_audio), [])
        # One output device: GNOME 51 hides the output menu button, the slider stays (volume.js:173).
        one_output = [n for n in nodes if n["name"] != "Open sound output menu"]
        self.assertEqual(shell.a11y_problems("quick-settings", one_output), [])
        no_slider = [n for n in nodes if n["name"] != "Volume"]
        self.assertTrue(shell.a11y_problems("quick-settings", no_slider))
        half = [n for n in nodes if n["name"] != "Bluetooth Menu"]
        self.assertTrue(shell.a11y_problems("quick-settings", half))

    def test_dropped_renamed_retyped_or_reordered_controls_fail(self):
        nodes = nodes_from(golden("quick-settings"))
        dropped = [n for n in nodes if n["name"] != "Do Not Disturb"]
        renamed = [dict(n, name="Quiet") if n["name"] == "Dark Style" else n for n in nodes]
        retyped = [dict(n, role="check box") if n["name"] == "Night Light" else n for n in nodes]
        order = [n["name"] for n in nodes]
        swapped = list(nodes)
        i, j = order.index("Take Screenshot"), order.index("Lock Screen")
        swapped[i], swapped[j] = swapped[j], swapped[i]
        for label, broken in (("dropped", dropped), ("renamed", renamed), ("retyped", retyped), ("reordered", swapped)):
            with self.subTest(label):
                self.assertTrue(shell.a11y_problems("quick-settings", broken))
        no_frame = [n for n in nodes_from(golden("overview")) if n["toplevel"] != "Dash"]
        self.assertTrue(shell.a11y_problems("overview", no_frame))

    def test_dash_apps_and_preview_close_depend_on_the_machine(self):
        nodes = [n for n in nodes_from(golden("overview")) if not n["name"].startswith("tuna-test-")
                 and n["name"] != "Close"]
        extra = [{"role": "button", "name": "Files", "toplevel": "Dash"}]
        self.assertEqual(shell.a11y_problems("overview", nodes + extra), [])
        without_show_apps = [n for n in nodes if n["name"] != "Show Apps"]
        self.assertTrue(shell.a11y_problems("overview", without_show_apps))


class Points(unittest.TestCase):
    def test_a_control_is_its_layer_origin_plus_window_extents(self):
        # The real tray item: outer `button` and inner `toggle button`, nested.
        nodes = [{"name": "Tray", "role": "button", "toplevel": "Top Bar", "extents": [1124, 0, 48, 32]},
                 {"name": "Tray", "role": "toggle button", "toplevel": "Top Bar", "extents": [1127, 3, 42, 26]}]
        scene = {"layers": [BAR]}
        self.assertEqual(shell.node_point(nodes, "Tray", scene, "Top Bar"), (1148, 16))
        grid = {"layers": [BAR, {"namespace": "tuna-shell-appgrid", "rect": [0, 120, 1280, 600]}]}
        tile = [{"name": "App", "role": "button", "toplevel": "App Grid", "extents": [100, 50, 96, 96]}]
        self.assertEqual(shell.node_point(tile, "App", grid, "App Grid"), (148, 218))

    def test_a_banner_read_while_it_slides_in_is_clicked_as_one_control(self):
        # marlin-vm run 51157699763: the title's x was read a frame after the banner's.
        nodes = [{"name": "Sign in to Network", "role": "alert", "toplevel": "Notifications",
                  "extents": [2, 9, 513, 102]},
                 {"name": "Sign in to Network", "role": "label", "toplevel": "Notifications",
                  "extents": [1, 47, 487, 19]}]
        scene = {"layers": [{"namespace": "tuna-shell-banners", "rect": [380, 40, 521, 110]}]}
        with self.assertRaises(shell.GateError):
            shell.node_point(nodes, "Sign in to Network", scene, "Notifications")
        self.assertEqual(shell.node_point(nodes, "Sign in to Network", scene, "Notifications", roles=("alert",)),
                         (638, 100))
        gate = inspect.getsource(shell.ShellGates.captive_portal)
        self.assertIn('roles=("alert",)', gate)

    def test_ambiguous_missing_or_unplaceable_controls_are_refused(self):
        scene = {"layers": [BAR]}
        apart = [{"name": "X", "role": "button", "toplevel": "Top Bar", "extents": [0, 0, 20, 20]},
                 {"name": "X", "role": "button", "toplevel": "Top Bar", "extents": [100, 0, 20, 20]}]
        for nodes, frame, sc in ((apart, "Top Bar", scene), ([], "Top Bar", scene),
                                 (apart[:1], "Unknown", scene), (apart[:1], "Top Bar", {"layers": [BAR, BAR]})):
            with self.subTest(frame=frame), self.assertRaises(shell.GateError):
                shell.node_point(nodes, "X", sc, frame)


def thumbs(n=3, active=0):
    left = round((1280 - (n * 43 + (n - 1) * 6)) / 2)
    return [{"workspace": i, "active": i == active, "alpha": 1.0, "rect": [left + 49 * i, 102, 43, 26]} for i in range(n)]


class Overview(unittest.TestCase):
    def scene(self, **extra):
        windows = [{"id": i, "app_id": a, "rect": r, "workspace": 0} for i, a, r in LIFECYCLE]
        windows.append({"id": 11, "app_id": "fixture", "rect": [360, 150, 560, 360], "workspace": 1})
        previews = [{"id": i, "rect": [100 + 200 * k, 300, 180, 120]} for k, (i, _, _) in enumerate(LIFECYCLE)]
        return {"outputs": [PRIMARY], "layers": [BAR], "windows": windows, "minimized": [], "previews": previews,
                "thumbnails": thumbs(), "active_workspace": 0,
                "workspace_cards": [{"workspace": 0, "active": True, "rect": [215, 152, 849, 509]}], **extra}

    def test_gnome_51_strip_at_1280x800(self):
        self.assertEqual([t["rect"][0] for t in thumbs()], [570, 619, 668])
        self.assertEqual(shell.strip_problems(self.scene(), {0, 1}), [])
        self.assertEqual(shell.picker_problems(self.scene(), 0), [])

    def test_strip_breakage(self):
        cases = {
            "two": self.scene(thumbnails=thumbs(2)),
            "size": self.scene(thumbnails=[dict(t, rect=t["rect"][:2] + [48, 30]) for t in thumbs()]),
            "row": self.scene(thumbnails=[dict(t, rect=[t["rect"][0], 140, 43, 26]) for t in thumbs()]),
            "active": self.scene(thumbnails=thumbs(active=1)),
            "no trailing empty": self.scene(thumbnails=thumbs()),
            "card": self.scene(workspace_cards=[{"workspace": 0, "active": True, "rect": [0, 32, 1280, 768]}]),
        }
        for label, scene in cases.items():
            occupied = {0, 1, 2} if label == "no trailing empty" else {0, 1}
            with self.subTest(label):
                self.assertTrue(shell.strip_problems(scene, occupied))

    def test_picker_breakage(self):
        missing = self.scene(previews=self.scene()["previews"][1:])
        unscaled = self.scene(previews=[{"id": 1, "rect": [190, 116, 900, 600]}] + self.scene()["previews"][1:])
        outside = self.scene(previews=[{"id": 1, "rect": [1200, 300, 180, 120]}] + self.scene()["previews"][1:])
        for label, scene in (("missing", missing), ("unscaled", unscaled), ("outside", outside)):
            with self.subTest(label):
                self.assertTrue(shell.picker_problems(scene, 0))

    def test_the_ring_is_vivid(self):
        self.assertTrue(shell.vivid((53, 132, 228)))   # GNOME blue accent
        self.assertTrue(shell.vivid((233, 84, 32)))    # Ubuntu orange accent
        self.assertFalse(shell.vivid((60, 60, 60)))


class Workspaces(unittest.TestCase):
    RECORD = {"from": 0, "to": 1, "motion": "slide", "gesture": False, "duration_ms": 200.0, "elapsed_ms": 201.0,
              "frames": 13, "retargets": 0, "reversed": False, "velocity": None}

    def test_the_slide_is_250_ms_times_the_slowdown(self):
        scene = {"animation_slowdown": 0.8}
        self.assertEqual(shell.slide_problems(self.RECORD, 0, 1, scene), [])
        self.assertTrue(shell.slide_problems(dict(self.RECORD, duration_ms=250.0), 0, 1, scene))
        self.assertEqual(shell.slide_problems(dict(self.RECORD, duration_ms=250.0), 0, 1, {}), [])
        for broken in (dict(self.RECORD, motion="off", frames=0), dict(self.RECORD, frames=1),
                       dict(self.RECORD, to=2), None):
            with self.subTest(broken=broken):
                self.assertTrue(shell.slide_problems(broken, 0, 1, scene))

    def test_a_new_record_is_one_finished_since(self):
        old = [self.RECORD]
        self.assertIsNone(shell.slide_record(old, {"workspace_slide": {"history": old}}))
        new = old + [dict(self.RECORD, **{"from": 1, "to": 0})]
        self.assertEqual(shell.slide_record(old, {"workspace_slide": {"history": new}})["to"], 0)

    def test_popup(self):
        self.assertEqual(shell.popup_problems({"samples": [{"rect": [540, 340, 200, 120]}], "gone": True}), [])
        self.assertTrue(shell.popup_problems({"samples": [], "gone": False}))
        self.assertTrue(shell.popup_problems({"samples": [{"rect": [540, 340, 200, 120]}], "gone": False}))


def touchpad_sample(progress=0.0, workspace=0, swipe=None, release=None, slide=None):
    return {"swipe": {"active": bool(swipe), "fingers": 3 if swipe else None, "orientation": swipe},
            "progress": progress, "open": progress == 1, "workspace": workspace, "release": release,
            "sliding": False, "slide": slide}


def touchpad_records(home=0):
    """What gates-touchpad reports of each step in a session that behaves,
    with the progress and releases D-TOUCHPAD-SWIPE measured."""
    def release(start, target, velocity=0.0):
        return {"from": start, "target": target, "velocity": velocity, "duration_ms": 200.0,
                "curve": "ease-out-cubic"}

    def slide(source, target):
        return {"from": source, "to": target, "motion": "slide", "gesture": True, "frames": 12}

    def record(step, before, held, after):
        return {"step": step, "device": {"name": "Synaptics TM3053-004", "kind": "touchpad", "natural_scroll": True},
                "before": before, "held": held, "after": after, "end": after, "device_gone": True}
    opened, closed, back = release(0.77, 1), release(0.18, 0), release(0.29, 0)
    there, home_again = slide(home, home + 1), slide(home + 1, home)
    at = touchpad_sample
    return {
        "overview-open": record("overview-open", at(0.0, home), [at(0.42, home, "vertical"), at(0.77, home, "vertical")],
                                at(1.0, home, release=opened)),
        "overview-close": record("overview-close", at(1.0, home, release=opened),
                                 [at(0.18, home, "vertical", opened)], at(0.0, home, release=closed)),
        "overview-cancel": record("overview-cancel", at(0.0, home, release=closed),
                                  [at(0.29, home, "vertical", closed)], at(0.0, home, release=back)),
        "workspace-next": record("workspace-next", at(0.0, home, release=back),
                                 [at(0.0, home, "horizontal", back)], at(0.0, home + 1, release=back, slide=there)),
        "workspace-previous": record("workspace-previous", at(0.0, home + 1, release=back, slide=there),
                                     [at(0.0, home + 1, "horizontal", back, there)],
                                     at(0.0, home, release=back, slide=home_again)),
    }


class Touchpad(unittest.TestCase):
    def test_a_session_that_behaves_has_no_problems(self):
        for home in (0, 2):
            self.assertEqual(shell.touchpad_problems(touchpad_records(home), home), [])

    def test_each_broken_observation_is_named(self):
        def unfollowed(r):
            for sample in r["overview-open"]["held"]:
                sample["progress"] = 0.0

        def stuck(r):
            r["overview-open"]["held"][1]["progress"] = 0.42

        def opened_early(r):
            r["overview-open"]["held"][0]["open"] = True

        def two_fingers(r):
            r["overview-open"]["held"][0]["swipe"]["fingers"] = 2

        def never_opened(r):
            r["overview-open"]["after"] |= {"progress": 0.0, "open": False}

        def never_closed(r):
            r["overview-close"]["after"] |= {"progress": 1.0, "open": True}

        def slow_opened(r):
            r["overview-cancel"]["after"] |= {"progress": 1.0, "open": True}
            r["overview-cancel"]["after"]["release"] = r["overview-cancel"]["after"]["release"] | {"target": 1}

        def slow_was_fast(r):
            r["overview-cancel"]["after"]["release"] = r["overview-cancel"]["after"]["release"] | {"velocity": 0.7}

        def no_release(r):
            r["overview-cancel"]["after"]["release"] = r["overview-cancel"]["before"]["release"]

        def no_switch(r):
            r["workspace-next"]["after"] |= {"workspace": 0, "slide": None}

        def not_a_gesture(r):
            r["workspace-previous"]["after"]["slide"]["gesture"] = False

        def left_behind(r):
            r["workspace-previous"]["device_gone"] = False

        def still_active(r):
            r["workspace-previous"]["end"]["swipe"]["active"] = True

        def reversed_scroll(r):
            r["overview-open"]["device"]["natural_scroll"] = False

        def nothing_held(r):
            r["overview-open"]["held"] = []

        def missing(r):
            del r["workspace-previous"]
        for change, message in (
                (unfollowed, "did not follow the held fingers"), (stuck, "stopped following"),
                (opened_early, "open before the release"), (two_fingers, "three-finger vertical swipe"),
                (never_opened, "overview-open: the release left the overview"),
                (never_closed, "overview-close: the release left the overview"),
                (slow_opened, "overview-cancel: the release left the overview"),
                (slow_was_fast, "velocity 0.7"), (no_release, "no release"),
                (no_switch, "workspace-next: workspace 0 is active, not 1"), (not_a_gesture, "not a gesture slide 1 -> 0"),
                (left_behind, "still lists the emulated clickpad"), (still_active, "a swipe is still active"),
                (reversed_scroll, "natural scrolling"), (nothing_held, "three-finger vertical swipe"),
                (missing, "workspace-previous: not run")):
            with self.subTest(change.__name__):
                records = json.loads(json.dumps(touchpad_records()))
                change(records)
                self.assertIn(message, "; ".join(shell.touchpad_problems(records, 0)))


class Windows(unittest.TestCase):
    def test_half_tiles(self):
        self.assertEqual(shell.half_rects(WORK), ([0, 32, 640, 768], [640, 32, 640, 768]))
        self.assertEqual(shell.half_rects([0, 32, 1281, 768]), ([0, 32, 640, 768], [641, 32, 640, 768]))

    def test_moves_and_resizes(self):
        self.assertEqual(shell.move_problems([360, 150, 560, 360], [460, 210, 560, 360], (100, 60), [560, 360]), [])
        self.assertEqual(shell.move_problems([360, 150, 560, 360], [310, 120, 560, 360], (-100, -60), [560, 360]), [])
        for after in ([400, 150, 560, 360], [460, 210, 600, 360], [570, 210, 560, 360]):
            with self.subTest(after=after):
                self.assertTrue(shell.move_problems([360, 150, 560, 360], after, (100, 60), [560, 360]))
        self.assertEqual(shell.resize_problems([360, 150, 560, 360], [310, 150, 610, 360], (50, 0), (-50, 0)), [])
        self.assertTrue(shell.resize_problems([360, 150, 560, 360], [360, 150, 610, 360], (50, 0), (-50, 0)))
        self.assertTrue(shell.resize_problems([360, 150, 560, 360], [360, 150, 580, 360], (60, 0)))

    def test_the_invisible_border(self):
        self.assertEqual(shell.shadow_problems([586, 386], [360, 150, 560, 360]), [])
        self.assertTrue(shell.shadow_problems([560, 360], [360, 150, 560, 360]))


class AccentColor(unittest.TestCase):
    BLUE = {"preview": (46, 91, 142), "desktop": (40, 50, 60)}

    def test_red_moves_both_channels_and_blue_comes_back(self):
        red = {**self.BLUE, "preview": (134, 47, 62)}
        self.assertEqual(shell.accent_preview_problems("red", self.BLUE["preview"], red["preview"]), [])
        self.assertEqual(shell.accent_preview_problems("blue", self.BLUE["preview"], (48, 90, 141)), [])
        for name, pixel in (("red", self.BLUE["preview"]),   # an accent that never changes
                            ("red", (134, 47, 100)), ("red", (90, 47, 62)),
                            ("blue", red["preview"]), ("blue", (46, 91, 149))):
            with self.subTest(name=name, pixel=pixel):
                self.assertTrue(shell.accent_preview_problems(name, self.BLUE["preview"], pixel))

    def test_the_desktop_beside_the_preview_must_not_change(self):
        self.assertEqual(shell.accent_desktop_problems((40, 50, 60), (46, 44, 60)), [])
        self.assertTrue(shell.accent_desktop_problems((40, 50, 60), (47, 50, 60)))

    def test_points_are_inside_and_outside_the_preview_and_clear_of_the_window(self):
        window = {"id": 1, "workspace": 1, "rect": [-29, 160, 650, 400]}
        scene = {"outputs": [PRIMARY], "layers": [BAR], "active_workspace": 1, "pointer_position": [1, 222],
                 "windows": [window]}
        preview = [0, 32, 640, 768]
        points = shell.accent_points(scene, preview)
        self.assertTrue(inside(points["preview"], preview))
        self.assertFalse(inside(points["desktop"], preview))
        for point in points.values():
            self.assertFalse(inside(point, [-69, 120, 730, 480]))
        for rect in ([-29, 32, 650, 768], [600, 32, 680, 768]):
            with self.subTest(rect=rect), self.assertRaisesRegex(shell.GateError, "clear"):
                shell.accent_points({**scene, "windows": [{**window, "rect": rect}]}, preview)


class Notifications(unittest.TestCase):
    def test_banner_is_top_centre(self):
        self.assertEqual(shell.banner_problems([400, 32, 480, 100], PRIMARY), [])
        for rect in ([0, 32, 480, 100], [400, 300, 480, 100], [1000, 32, 480, 100]):
            with self.subTest(rect=rect):
                self.assertTrue(shell.banner_problems(rect, PRIMARY))

    def test_closing_reasons_come_from_the_bus(self):
        events = [{"signal": "ready"}, {"signal": "ActionInvoked", "args": [7, "open"]},
                  {"signal": "NotificationClosed", "args": [7, 2]}, {"signal": "NotificationClosed", "args": [8, 1]}]
        self.assertEqual(shell.action_invoked(events, 7), "open")
        self.assertEqual((shell.closed_reason(events, 7), shell.closed_reason(events, 8)), (2, 1))
        self.assertIsNone(shell.closed_reason(events, 9))

    def test_one_banner_at_a_time(self):
        self.assertEqual(shell.queue_problems([{"a"}, {"a"}], "a", "b"), [])
        self.assertTrue(shell.queue_problems([{"a"}, {"a", "b"}], "a", "b"))
        self.assertTrue(shell.queue_problems([set(), {"b"}], "a", "b"))

    def test_collapsed_group(self):
        nodes = [{"name": "Tuna VM Gates", "description": "2 notifications, collapsed"}]
        self.assertIsNotNone(shell.group_node(nodes, "Tuna VM Gates"))
        self.assertIsNone(shell.group_node([{"name": "Tuna VM Gates", "description": "expanded"}], "Tuna VM Gates"))


class CaptivePortal(unittest.TestCase):
    OUTPUT = PRIMARY
    STARTED = {"connectivity": 2, "connection_id": "Wired connection 1"}
    SHOWN = {"nodes": [{"role": "label", "name": "Sign in to Network", "toplevel": "Notifications"},
                       {"role": "label", "name": "Wired connection 1", "toplevel": "Notifications"}]}
    WINDOW = {"id": 99, "app_id": "org.gnome.Shell.PortalHelper", "rect": [240, 100, 800, 600]}
    REQUESTS = [{"method": "GET", "path": "/nm-check", "status": 302},
                {"method": "GET", "path": "/portal", "status": 200}]
    ONLINE = {"connectivity": 4}

    def test_valid_captive_portal_flow_passes(self):
        self.assertEqual(shell.captive_portal_problems(
            self.STARTED, self.SHOWN, self.WINDOW, self.REQUESTS, self.ONLINE, self.OUTPUT), [])

    def test_broken_captive_portal_observations_fail(self):
        self.assertTrue(shell.captive_portal_problems(
            {"connectivity": 4, "connection_id": "Wired connection 1"},
            self.SHOWN, self.WINDOW, self.REQUESTS, self.ONLINE, self.OUTPUT))
        self.assertTrue(shell.captive_portal_problems(
            self.STARTED, {"nodes": []}, self.WINDOW, self.REQUESTS, self.ONLINE, self.OUTPUT))
        self.assertTrue(shell.captive_portal_problems(
            self.STARTED, self.SHOWN, None, self.REQUESTS, self.ONLINE, self.OUTPUT))
        self.assertTrue(shell.captive_portal_problems(
            self.STARTED, self.SHOWN, self.WINDOW, self.REQUESTS[:1], self.ONLINE, self.OUTPUT))
        self.assertTrue(shell.captive_portal_problems(
            self.STARTED, self.SHOWN, self.WINDOW, self.REQUESTS, {"connectivity": 2}, self.OUTPUT))


MODULE = "/usr/lib/gtk-3.0/modules/libcanberra-gtk3-module.so"
SINK = "alsa_output.pci-0000_00_04.0.analog-stereo"


def sound_identity(**changes):
    return {"packages": {"libcanberra": "1:0.30+r2+gc0620e4-6", "gtk3": "1:3.24.52-1", "tuna-desktop": "1.0.0-1"},
            "libcanberra_shipped": True,
            "module": {"path": "/usr/lib/gtk-3.0/modules/libcanberra-gtk-module.so", "realpath": MODULE,
                       "sha256": "ab" * 32},
            "sink": {"defaults": [SINK], "sinks": [
                {"id": 44, "node.name": SINK, "factory.name": "api.alsa.pcm.sink",
                 "kernel_driver": "snd_hda_intel"}]}, **changes}


def sound_case(present=True, peak=None, **changes):
    peak = (9000 if present else 0) if peak is None else peak
    return {"module": "present" if present else "absent", "backend": "wayland", "sink": SINK,
            "module_maps": [MODULE] if present else [], "shown": True, "streams": [],
            "settings": {"gtk-enable-event-sounds": True, "gtk-enable-input-feedback-sounds": True,
                         "gtk-sound-theme-name": "freedesktop"},
            "pcm": {"bytes": 384000, "expected_bytes": 384000, "sha256": "cd" * 32, "peak": peak, "rms": peak / 20},
            **changes}


class SoundFeedback(unittest.TestCase):
    def problems(self, identity=None, positive=None, control=None):
        return shell.sound_feedback_problems(identity or sound_identity(), positive or sound_case(),
                                             control or sound_case(False))

    def test_both_cases_good_pass(self):
        self.assertEqual(self.problems(), [])

    def test_a_silent_module_reports_the_clients_settings_and_streams(self):
        silent = sound_case(peak=0, streams=[{"id": 52}, {"id": 53}])
        message, = self.problems(positive=silent)
        self.assertTrue(message.startswith("with the module, the sink's monitor peaked at 0 (RMS 0.0), not a sound"))
        self.assertIn(str(silent["settings"]), message)
        self.assertIn("2 output streams seen", message)
        self.assertIn("0 output streams seen", "; ".join(self.problems(positive=sound_case(peak=0))))

    def test_each_broken_observation_is_named(self):
        sink = sound_identity()["sink"]["sinks"][0]
        null = {**sink, "node.name": "auto_null", "factory.name": "support.null-audio-sink", "kernel_driver": None}
        short = {**sound_case(False)["pcm"], "bytes": 1000}
        cases = {
            "positive silent": ({"positive": sound_case(peak=0)}, "with the module, the sink's monitor"),
            "positive barely above silence": ({"positive": sound_case(peak=100)}, "with the module, the sink's monitor"),
            "module not mapped": ({"positive": sound_case(module_maps=[])}, "did not map"),
            "another file mapped": ({"positive": sound_case(module_maps=["/opt/libcanberra-gtk3-module.so"])},
                                    "did not map"),
            "module mapped in the control": ({"control": sound_case(False, module_maps=[MODULE])}, "still mapped"),
            "sound in the control": ({"control": sound_case(False, peak=9000)}, "without the module"),
            "control dialog not shown": ({"control": sound_case(False, shown=False)}, "dialog was not shown"),
            "control capture too short": ({"control": sound_case(False, pcm=short)}, "too short"),
            "cases on different backends": ({"control": sound_case(False, backend="x11")}, "differ"),
            "null sink": ({"identity": sound_identity(sink={"defaults": ["auto_null"], "sinks": [null]})}, "HDA"),
            "no default sink": ({"identity": sound_identity(sink={"defaults": [], "sinks": []})}, "default"),
            "ambiguous sink": ({"identity": sound_identity(sink={"defaults": [SINK], "sinks": [sink, sink]})},
                               "default"),
            "capture of another sink": ({"positive": sound_case(sink="other")}, "not the default"),
            "libcanberra not shipped": ({"identity": sound_identity(libcanberra_shipped=False)}, "shipped"),
            "package missing": ({"identity": sound_identity(packages={"libcanberra": "1", "gtk3": None,
                                                                      "tuna-desktop": "1"})}, "gtk3"),
        }
        for name, (changes, message) in cases.items():
            with self.subTest(name):
                self.assertIn(message, "; ".join(self.problems(**changes)))


STEREO = {"name": "output:analog-stereo", "description": "Analog Stereo Output"}
SURROUND_50 = {"name": "output:analog-surround-50", "description": "Analog Surround 5.0 Output"}
SURROUND = {"name": "output:analog-surround-51", "description": "Analog Surround 5.1 Output"}
SURROUND_40, SURROUND_41, SURROUND_71 = (
    {"name": f"output:analog-surround-{n}", "description": f"Analog Surround {n[0]}.{n[1]} Output"}
    for n in ("40", "41", "71"))
CARD = "alsa_card.usb-QEMU_QEMU_USB_Audio_1-00"
HDA_OUTPUT = "Line Out \u2013 Built-in Audio Analog Stereo"


class SoundProfile(unittest.TestCase):
    def reading(self, active=SURROUND, **changes):
        return {"card": {"id": 70, "name": CARD, "active": active, "profiles": [STEREO, SURROUND]},
                "default": "usb." + active["name"], "default_device": 70, "stored": active["name"],
                "outputs": [HDA_OUTPUT, "Analog Output \u2013 QEMU USB Audio " + active["description"]], **changes}

    def test_a_followed_profile_passes_and_each_miss_is_named(self):
        start = self.reading(STEREO)
        self.assertEqual(shell.profile_problems(start, self.reading(), SURROUND["description"]), [])
        for changes, message in (({"card": start["card"]}, "active profile"), ({"card": None}, "card is gone"),
                                 ({"default_device": 44}, "default output"), ({"outputs": start["outputs"]}, "outputs"),
                                 ({"stored": None}, "stored")):
            with self.subTest(message):
                self.assertIn(message, "; ".join(
                    shell.profile_problems(start, self.reading(**changes), SURROUND["description"])))

    def test_the_shell_list_shows_the_new_output_and_not_the_old_one(self):
        old, new = self.reading(STEREO)["outputs"], self.reading()["outputs"]
        rows = [{"role": "button", "name": name} for name in new]
        self.assertEqual(shell.shell_output_problems(rows, old, new), [])
        self.assertTrue(shell.shell_output_problems(rows[:1], old, new))
        self.assertTrue(shell.shell_output_problems(rows + [{"role": "button", "name": old[1]}], old, new))

    def test_labels_belong_to_the_row_above_them(self):
        nodes = [{"role": "combo box", "name": "Output Device", "depth": 3}, {"role": "label", "name": "x", "depth": 5},
                 {"role": "combo box", "name": "Configuration", "depth": 3}, {"role": "label", "name": "y", "depth": 4}]
        self.assertEqual(shell.labels_under(nodes, 0), ["x"])
        self.assertEqual(shell.labels_under(nodes, 2), ["y"])


def balance_reading(route=(0.0429, 0.125), node=None, driver="snd_hda_intel", **changes):
    sink = {"id": 44, "node.name": SINK, "factory.name": "api.alsa.pcm.sink", "kernel_driver": driver}
    return {"sink": {"defaults": [SINK], "sinks": [sink]}, "node": list(route if node is None else node),
            "muted": False, "route": {"device": 40, "index": 3, "port": 0, "volumes": list(route)}, **changes}


class SoundBalance(unittest.TestCase):
    def test_only_a_stereo_hda_sink_with_an_active_route_is_usable(self):
        self.assertEqual(shell.balance_sink_problems(balance_reading()), [])
        for name, reading, message in (
                ("usb", balance_reading(driver="snd-usb-audio"), "not the ALSA HDA device"),
                ("no route", balance_reading(route=(0.1, 0.1), **{"node": [0.1, 0.1]}) | {"route": None}, "active output Route"),
                ("mono", balance_reading(route=(0.1,)), "two channels")):
            with self.subTest(name):
                self.assertIn(message, "; ".join(shell.balance_sink_problems(reading)))

    def test_the_slider_must_scale_both_channels_and_each_miss_is_named(self):
        before = balance_reading()
        self.assertEqual(shell.balance_problems(before, balance_reading((0.02197, 0.064))), [])
        self.assertEqual(shell.balance_problems(before, balance_reading((0.0225, 0.064))), [], "rounding is tolerated")
        for name, after, message in (
                ("flattened", balance_reading((0.064, 0.064)), "ratio"),
                ("swapped", balance_reading((0.064, 0.02197)), "ratio"),
                ("silenced", balance_reading((0.0, 0.064)), "ratio"),
                ("unmoved", before, "loudest channel"),
                ("node disagrees", balance_reading((0.02197, 0.064), node=(0.064, 0.064)), "sink node"),
                ("route gone", balance_reading() | {"route": None}, "active output Route")):
            with self.subTest(name):
                self.assertIn(message, "; ".join(shell.balance_problems(before, after)))


WIRED = {"uuid": "11111111-2222-3333-4444-555555555555", "id": "Wired connection 1",
         "path": "/org/freedesktop/NetworkManager/Settings/1"}
OTHER_WIRED = {"uuid": "99999999-2222-3333-4444-555555555555", "id": "Wired connection 2",
               "path": "/org/freedesktop/NetworkManager/Settings/2"}


def network_reading(connection=WIRED, **changes):
    return {"device": "/org/freedesktop/NetworkManager/Devices/2", "interface": "enp0s2", "driver": "virtio_net",
            "state": 100 if connection else 30, "reason": 0 if connection else 39, "connection": connection, **changes}


REFUSAL = ('Dec 24 09:19:57.1 marlin NetworkManager[707]: <info>  [1.2] audit: op="connection-deactivate" '
           f'uuid="{WIRED["uuid"]}" name="Wired connection 1" pid=900 uid=1000 result="fail" '
           'reason="Not authorized to deactivate connections"')


# The Wired switch in Settings' window, where run 51577526825's frame has it.
SWITCH_EXTENTS = [791, 123, 46, 27]


def network_panel(title="Connected", checked=True, focused=None, switch=True, extents=SWITCH_EXTENTS):
    """Stock Settings' Network panel as the settings probe recorded it on the
    installed image (ci run 51465574688), without its unnamed containers. The
    switch is named by its row's title, which the device's state changes."""
    rows = [("grouping", "Network", 9), ("grouping", "Wired", 22), ("label", "Wired", 26),
            ("button", "Add Ethernet Connection", 25), ("list item", title, 28), ("label", title, 31),
            *([("switch", title, 31)] if switch else []), ("button", "Network Options", 31),
            ("grouping", "VPN", 18), ("button", "Add VPN", 21), ("grouping", "Proxy", 18), ("button", "Proxy", 22)]
    return [{"role": role, "name": name, "depth": depth, "checked": role == "switch" and checked,
             "focused": focused is not None and role == focused,
             "extents": list(extents) if role == "switch" else [0, 0, 0, 0]} for role, name, depth in rows]


NAME_EXTENTS = [400, 270, 480, 24]
POWER_ROWS = ("Suspend", "Restart\u2026", "Power Off\u2026", "Log Out\u2026")


def users_reading(real_name=""):
    return {"user_name": "tuna-test", "real_name": real_name}


def node(role, name, depth, extents=(0, 0, 0, 0)):
    return {"role": role, "name": name, "depth": depth, "checked": False, "focused": False, "extents": list(extents)}


# Settings' Region page, its Formats chooser and its printers panel as the
# settings probe recorded them (ci run 51728625142), trimmed.
FORMATS_ROW_EXTENTS, GERMANY_EXTENTS, SELECT_EXTENTS = [333, 231, 558, 54], [129, 294, 133, 18], [800, 10, 60, 34]
UNLOCK_EXTENTS, ADD_PRINTER_EXTENTS = [869, 46, 30, 34], [533, 460, 159, 44]
REGION_NAMES = {"": "United States", "de_DE.UTF-8": "Germany"}
# The Add Printer dialog as ci run 51782434998 dumped it, trimmed; its own window.
# Its place and app_id in the scene are those of ci run 51920681093.
ADD_DIALOG_RECT = [400, 171, 480, 490]
BT_SWITCH_EXTENTS = [820, 10, 46, 27]
SEARCH_EXTENTS, PAGE_EXTENTS, ADD_EXTENTS = [0, 432, 456, 34], [0, 46, 480, 386], [382, 0, 85, 34]
FAKE_ADDRESS, FAKE_QUEUE = "127.0.0.1:8631", "tuna-loopback"


class SettingsNetwork(unittest.TestCase):
    def test_the_switch_is_the_one_in_the_wired_group_whatever_its_name(self):
        for title in ("Connected", "another title"):
            nodes = network_panel(title)
            self.assertEqual(shell.wired_switch(nodes)["name"], title)
        self.assertIsNone(shell.wired_switch(network_panel(switch=False)))
        elsewhere = network_panel(switch=False) + [{"role": "switch", "name": "Connected", "depth": 25}]
        self.assertIsNone(shell.wired_switch(elsewhere), "a switch of another group is not the wired one")
        with self.assertRaisesRegex(shell.GateError, "2 switches"):
            shell.wired_switch(network_panel() + network_panel())

    def test_the_tile_is_on_when_either_exposure_is_checked(self):
        def tile(checked, role="toggle button", name="Wired"):
            return {"role": role, "name": name, "toplevel": "Top Bar", "checked": checked}
        self.assertIsNone(shell.wired_tile([tile(True, role="label"), tile(True, name="Wired Menu")]))
        self.assertIs(shell.wired_tile([tile(False)]), False)
        self.assertIs(shell.wired_tile([tile(True), tile(False)]), True)

    def test_the_device_must_be_up_on_the_saved_connection_or_down(self):
        start = network_reading()
        self.assertEqual(shell.network_problems(start, start, True), [])
        self.assertEqual(shell.network_problems(start, network_reading(None), False), [])
        for up, now, message in (
                (True, network_reading(None), "state 30, not activated (100)"),
                (True, network_reading(OTHER_WIRED), "not the saved 'Wired connection 1'"),
                (True, network_reading(state=70), "state 70"),
                (True, network_reading(device="/other"), "is now /other"),
                (True, network_reading(driver="e1000e"), "virtio-net"),
                (False, start, "state 100, not disconnected (30)"),
                (False, network_reading(state=30), "still names")):
            with self.subTest(message):
                self.assertIn(message, "; ".join(shell.network_problems(start, now, up)))


    def test_the_conclusion_names_the_decisive_fact(self):
        on, off = ({"checked": checked, "name": "Connected", "focus": None} for checked in (True, False))
        for diagnosis, up, message in (
                ({"switch": off, "states": [100]}, False, "the switch reads off, but"),
                ({"switch": on, "states": [100, 30, 40]}, False, "saw the states 100, 30, 40"),
                ({"switch": off, "states": [30]}, True, "the switch still reads off, with the focus on nothing"),
                ({"switch": on, "pressed": off, "states": [100]}, False,
                 "the switch read off after the click and then went back to on"),
                ({"switch": on, "pressed": on, "states": [100]}, False, "the switch still reads on"),
                ({"switch": on, "pressed": {"error": "x"}, "states": [100]}, False, "the switch still reads on"),
                ({"switch": {"checked": None}, "states": [100]}, False, "the switch is gone"),
                ({"switch": {"error": "x"}, "states": [100]}, False, "the switch could not be read"),
                ({"switch": off, "states": [100], "journal": {"lines": None}}, False, "the switch reads off"),
                ({"switch": off, "states": [100], "journal": {"lines": [REFUSAL]}}, False, "refused: Not authorized")):
            with self.subTest(message):
                self.assertIn(message, shell.network_conclusion(diagnosis, up))


# ---- a fake session the gates drive ----------------------------------------

class Clock:
    def __init__(self):
        self.now = 1000.0

    def sleep(self, seconds):
        self.now += seconds

    def monotonic(self):
        self.now += 0.01
        return self.now


def inside(point, rect):
    return rect[0] <= point[0] < rect[0] + rect[2] and rect[1] <= point[1] < rect[1] + rect[3]


def golden_lines(stage, frame):
    return dict(shell.golden_groups(golden(stage)))[frame]


ABSENT = ("Bluetooth", "Printers", "Mobile Network", "Power Mode")


class World:
    """The compositor, the shell and the guest probe, by their documented rules."""
    APP = "Tuna VM Gates"
    BANNER = [400, 32, 480, 100]
    DASH = [520, 730, 240, 64]
    GRID = [0, 140, 1280, 560]

    def __init__(self, quirks=()):
        self.quirks = set(quirks)
        self.windows = {i: {"id": i, "app_id": a, "rect": list(r), "workspace": 0, "layout": "floating",
                            "stash": None} for i, a, r in LIFECYCLE}
        self.stack, self.mru, self.focused, self.active = [1, 2, 3, 4], [4, 3, 2, 1], 4, 0
        self.minimized, self.fixtures, self.next_id = set(), {}, 10
        self.overview = self.grid_open = False
        self.prev_focus = None
        self.pointer, self.down, self.grab, self.super_held, self.preview = [640.0, 400.0], False, None, False, None
        self.slides, self.layer_log = [], {}
        self.layer_seen = threading.Event()
        self.qs = self.date = self.expanded = False
        self.ui_focus, self.banner_focus = 0, False
        self.notes, self.events, self.dnd, self.next_note = [], [], False, 1
        self.card = self.stored = self.settings_focus = self.profile_item = self.row_shows = None
        # The Configuration list: surround 5.1 is not the first choice beside the active one.
        self.profiles = (STEREO, SURROUND_50) if "profile-no-51" in self.quirks else (STEREO, SURROUND_50, SURROUND)
        if "profile-many" in self.quirks:
            self.profiles = (STEREO, SURROUND_40, SURROUND_41, SURROUND_50, SURROUND, SURROUND_71)
        elif "profile-above" in self.quirks:
            self.profiles = (SURROUND, SURROUND_50, STEREO)
        # The accessibility tree may list the profiles in another order than the arrow keys visit them.
        self.profile_tree = sorted(self.profiles, key=lambda p: p["name"], reverse=True) \
            if "profile-tree-order" in self.quirks else self.profiles
        self.arrows, self.arrows_due, self.focus_blink, self.profile_picks = [], [], False, []
        self.plugs = 0
        self.sound_menu = False
        self.apps, self.page, self.launch_name = [f"Base App {i:02d}" for i in range(10)], 0, None
        self.connectivity, self.portal_requests, self.portal_win = 4, [], None
        self.portal_conn, self.portal_stopped = "Wired connection 1", False
        self.scale = 1.0
        self.sound_plays, self.sound_stopped = [], False
        # The HDA card's linear channel volumes, at a level a gate must put back.
        self.volumes, self.muted, self.balance_saved = [0.512, 0.512], True, None
        self.osd_until = 0.0
        self.panel, self.wired, self.wired_saved = None, WIRED, None
        self.a11y_late_served = set()
        self.goa_reads, self.bt_reads = 0, 0
        self.bt_adapter, self.bt_on, self.bt_clicks, self.bt_releases = False, True, 0, 0
        # The clicks on the Network panel's switch, a layout still to settle, and
        # the switch's own state when it is not the device's.
        self.clicks, self.late_layout, self.switch_shows = [], "network-late-layout" in self.quirks, None
        self.switch_reverts = False
        self.accent, self.accents = "purple", []
        # AccountsService RealName (useradd without -c leaves it empty), Settings' Name entry, the dialogs.
        self.real_name, self.users_saved, self.entry, self.entry_focused = "", None, "", False
        self.power_menu = self.end_session = self.auth_dialog = self.logged_out = False
        self.log_outs = []
        # org.gnome.system.locale region, Settings' Formats chooser and its printers panel.
        self.region, self.region_saved, self.chooser, self.picked, self.row_clicks = "", None, False, "", 0
        self.unlocked, self.add_dialog, self.password, self.printer_clicks = False, False, "", []
        self.entry_active, self.address, self.row_selected, self.queues = False, "", False, {}

    def region_probe(self, sub):
        if sub == "start":
            self.region_saved = self.region
        elif sub == "release":
            saved, self.region_saved = self.region_saved, None
            if saved is None:
                return {"released": True, "restored": None}
            self.close_settings()
            if "region-not-restored" not in self.quirks:
                self.region = saved
            return {"released": True, "restored": {"region": self.region}}
        elif sub == "settings":
            self.open_settings("region")
            self.chooser, self.picked = False, self.region
            return {"pid": 900}
        else:
            assert sub == "read", sub
        return {"region": self.region, "locale1": ["LANG=en_US.UTF-8"], "formats_locale": None}

    def printers_probe(self, sub):
        if sub == "release":
            self.close_settings()
            if "printers-queue-stuck" not in self.quirks:
                self.queues = {}
            return {"released": True, "queues_left": sorted(self.queues)}
        if sub == "settings":
            self.open_settings("printers")
            return {"pid": 900}
        if sub == "journal":
            return {"lines": ["polkit: x"]}
        if sub == "queue":
            return {"queues": dict(self.queues)}
        assert sub == "start", sub
        return {"since": 1, "address": FAKE_ADDRESS}

    def updates_probe(self, sub):
        if sub == "settings":
            self.open_settings("system")
            return {"pid": 900}
        if sub == "release":
            self.close_settings()
            return {"released": True}
        assert sub == "read", sub
        session_owners = {"org.freedesktop.PackageKit": None}
        if "updates-omitted-service" not in self.quirks:
            session_owners["org.gnome.Software"] = (
                {"pid": 910, "comm": "gnome-software"} if "updates-software-owned" in self.quirks else None
            )
        system_pk = None
        if "updates-packagekit-owned" in self.quirks:
            system_pk = {"pid": 920, "comm": "packagekitd"}
        elif "updates-packagekit-pid-none" in self.quirks:
            system_pk = {"pid": None}
        system_owners = {"org.freedesktop.PackageKit": system_pk,
                         "org.gnome.Software": None}
        session_act = ["org.freedesktop.Notifications"] + (
            ["org.gnome.Software"] if "updates-software-activatable" in self.quirks else [])
        system_act = ["org.freedesktop.Accounts"] + (
            ["org.freedesktop.PackageKit"] if "updates-packagekit-activatable" in self.quirks else [])
        buses = {"session": {"owners": session_owners, "activatable": session_act},
                 "system": {"owners": system_owners, "activatable": system_act}}
        if "updates-missing-bus" in self.quirks:
            del buses["session"]
        return buses

    def sharing_probe(self, sub):
        if sub == "settings":
            self.open_settings("sharing")
            return {"pid": 900}
        if sub == "release":
            self.close_settings()
            return {"released": True}
        assert sub == "read", sub
        rygel = "sharing-rygel" in self.quirks
        return {"file_sharing_schema": "sharing-schema" in self.quirks,
                "rygel_found": rygel, "rygel_path": "/usr/bin/rygel" if rygel else None}

    def online_accounts_probe(self, sub):
        if sub == "settings":
            self.open_settings("online-accounts")
            return {"pid": 900}
        if sub == "release":
            self.close_settings()
            return {"released": True}
        assert sub == "read", sub
        if "goa-missing-bus" in self.quirks:
            return {"bus": "wrong"}
        owned = any(q in self.quirks for q in ("goa-owned-empty", "goa-account-present", "goa-bus-error",
                                               "goa-truncated"))
        result = {"bus": "session", "service": "org.gnome.OnlineAccounts", "path": "/org/gnome/OnlineAccounts",
                  "owned": owned, "owner": {"pid": 930, "comm": "goa-daemon"} if owned else None,
                  "activatable": True, "objects": {}, "object_count": 0, "truncated": False}
        if "goa-bus-error" in self.quirks:
            result["error"] = "GDBus.Error:org.freedesktop.DBus.Error.AccessDenied: denied"
        elif "goa-account-present" in self.quirks:
            result["objects"] = {"/org/gnome/OnlineAccounts/Accounts/account_1": ["org.gnome.OnlineAccounts.Account"]}
            result["object_count"] = 1
        elif "goa-owned-empty" in self.quirks:
            result["objects"] = {"/org/gnome/OnlineAccounts/Manager": ["org.gnome.OnlineAccounts.Manager"]}
            result["object_count"] = 1
        elif "goa-truncated" in self.quirks:
            result["object_count"] = 65
            result["truncated"] = True
        return result

    def bluetooth_probe(self, sub):
        if sub == "start":
            for quirk, error in (("bt-no-vhci", "no /dev/vhci: Module hci_vhci not found"),
                                 ("bt-no-adapter", "no hci adapter appeared")):
                if quirk in self.quirks:
                    return {"ok": False, "error": error, "diagnostics": {"kernel": ["hci"], "emulator": []}}
            self.bt_adapter, self.bt_on = True, True
            return {"ok": True, "reading": self.bluetooth_probe("read")}
        if sub == "settings":
            self.open_settings("bluetooth")
            return {"pid": 900}
        if sub == "release":
            self.close_settings()
            self.bt_releases += 1
            left = ["hci0"] if "bt-not-released" in self.quirks else []
            errors = ["modprobe -r mac80211_hwsim exited 1"] if "bt-cleanup-error" in self.quirks else []
            self.bt_adapter = False
            return {"released": True, "adapters_left": left, "errors": errors}
        assert sub == "read", sub
        return {"adapters": {"/org/bluez/hci0": self.bt_on or "bt-powered-stuck" in self.quirks},
                "rfkill": [{"name": "hci0", "soft": not self.bt_on and "bt-rfkill-open" not in self.quirks,
                            "hard": False}]}

    def bt_airplane(self):
        """gsd-rfkill: with no other switch unblocked, Bluetooth off is Airplane
        Mode, and Settings then makes its Enable switch insensitive."""
        return "bt-only-rfkill" in self.quirks and self.bt_adapter and not self.bt_on

    def click_bt_switch(self):
        self.bt_clicks += 1
        if "bt-switch-dead" not in self.quirks and not self.bt_airplane():
            self.bt_on = not self.bt_on

    def click_formats(self):
        self.row_clicks += 1
        dead = "region-dead-row" in self.quirks or ("region-click-lost" in self.quirks and self.row_clicks == 1)
        self.chooser = not dead

    def click_germany(self):
        self.picked = "de_DE.UTF-8"

    def click_select(self):
        self.chooser = False
        if "region-select-ignored" not in self.quirks:
            self.region = self.picked

    def click_unlock(self):
        self.printer_clicks.append("unlock")
        self.auth_dialog, self.password = "printers-no-polkit" not in self.quirks, ""

    def click_add_printer(self):
        self.printer_clicks.append("add")
        self.add_dialog = self.unlocked
        if self.add_dialog:
            owner = 4242 if "printers-foreign-dialog" in self.quirks else 90
            self.windows[91] = {"id": 91, "app_id": "gnome-control-center", "rect": list(ADD_DIALOG_RECT),
                                "application_window_id": owner, "workspace": 0, "layout": "floating", "stash": None}
            self.stack.append(91)
            self.focus(91)

    def found(self):
        return self.address == FAKE_ADDRESS and "printers-no-device" not in self.quirks

    def click_search(self):
        self.entry_active = True

    def click_row(self):
        self.row_selected = self.found()

    def click_add(self):
        if not self.row_selected:
            return
        self.printer_clicks.append("queue")
        self.add_dialog = self.entry_active = False
        self.close_window(91)
        if "printers-second-prompt" in self.quirks:
            self.auth_dialog, self.password = True, ""
        else:
            self.queue_added()

    def queue_added(self):
        if "printers-add-fails" not in self.quirks:
            self.queues = {FAKE_QUEUE: f"ipp://{FAKE_ADDRESS}/printers/{FAKE_QUEUE}"}

    def printers_targets(self):
        if self.add_dialog:
            return [(SEARCH_EXTENTS, self.click_search), (PAGE_EXTENTS[:3] + [48], self.click_row),
                    (ADD_EXTENTS, self.click_add)]
        return [(UNLOCK_EXTENTS, self.click_unlock), (ADD_PRINTER_EXTENTS, self.click_add_printer)]

    def region_targets(self):
        if self.chooser:
            return [(GERMANY_EXTENTS, self.click_germany), (SELECT_EXTENTS, self.click_select)]
        return [(FORMATS_ROW_EXTENTS, self.click_formats)]

    def region_nodes(self):
        shown = REGION_NAMES[self.region]
        nodes = [node("button", "Formats", 21, FORMATS_ROW_EXTENTS), node("label", "Formats", 24),
                 node("label", shown, 24)]
        if self.chooser:
            nodes += [node("dialog", "Formats", 3, [0, 0, 900, 600]), node("list item", "", 23),
                      node("label", "Germany (German)", 25, GERMANY_EXTENTS), node("button", "Select", 17, SELECT_EXTENTS)]
        return nodes

    def printers_nodes(self):
        nodes = [node("grouping", "Printers", 9), node("button", "Add Printer\u2026", 20, ADD_PRINTER_EXTENTS)]
        if not self.unlocked:
            nodes.append(node("button", "Unlock\u2026", 18, UNLOCK_EXTENTS))
        if self.add_dialog:
            dialog = [node("frame", "Add Printer", 1, [0, 0, 480, 490]), node("button", "Cancel", 9),
                      node("button", "Add", 9, ADD_EXTENTS), node("entry", "", 9, SEARCH_EXTENTS)]
            if not self.found():
                dialog += [node("grouping", "No Printers Found", 9, PAGE_EXTENTS),
                           node("label", "No Printers Found", 12)]
            nodes += [{**n, "toplevel": "Add Printer"} for n in dialog]
        return nodes

    def appearance(self, sub, key=None, value=None):
        if sub == "set":
            assert key == "accent-color", key
            self.accents.append(value)
            if value == "red" and "accent-set-fails" in self.quirks:
                return {"gates_error": "RuntimeError: no gsettings"}
            self.accent = value
        return {"accent-color": self.accent}

    def sound(self, sub, *args):
        if sub == "identity":
            return sound_identity(libcanberra_shipped="sound-not-shipped" not in self.quirks)
        if sub == "stop":
            self.sound_stopped = True
            return {"errors": []}
        assert sub == "play", sub
        module, backend = args
        self.sound_plays.append((module, backend))
        silent = "sound-silent" in self.quirks or ("sound-silent-on-wayland" in self.quirks and backend == "wayland")
        if module == "present":
            return sound_case(peak=0 if silent else None, backend=backend)
        return sound_case(False, peak=9000 if "sound-in-control" in self.quirks else 0, backend=backend)

    def switch_wired(self):
        """Settings' switch: its device goes down, or up on a connection."""
        if "network-settings-dead" in self.quirks:
            return
        if "network-refused" in self.quirks:  # the switch moves, the device does not
            self.switch_shows = False
            return
        if "network-reverted" in self.quirks:  # the switch moves, and is back at the read after next
            self.switch_shows, self.switch_reverts = False, True
            return
        again = OTHER_WIRED if "network-wrong-connection" in self.quirks else WIRED
        self.wired = None if self.wired else again

    def click_switch(self):
        self.clicks.append(tuple(self.pointer))
        self.switch_wired()

    def network(self, sub):
        if sub == "start":
            self.wired_saved = self.wired
        elif sub == "release":
            saved, self.wired_saved = self.wired_saved, None
            if saved is None:
                return {"released": True, "restored": None}
            self.close_settings()
            if "network-not-restored" not in self.quirks:
                self.wired = saved
            return {"released": True, "restored": network_reading(self.wired)}
        elif sub == "settings":
            self.open_settings("network")
            return {"pid": 900}
        elif sub in ("settings-log", "journal", "session"):
            assert 90 in self.windows, "Settings is still open"
            if "diagnosis-fails" in self.quirks:
                return {"gates_error": f"RuntimeError: no {sub}"}
            if sub == "session":
                return {"pid": 900, "cgroup": "/user.slice/x.service", "session": None}
            lines = [f"{sub} {n} " + "x" * 280 for n in range(15)]
            if sub == "journal" and "network-refused" in self.quirks:
                lines.append(REFUSAL)
            return {"lines": lines}
        else:
            assert sub == "read", sub
        return network_reading(self.wired)

    def shown_name(self):
        return self.real_name or "tuna-test"

    def users(self, sub):
        if sub == "start":
            self.users_saved = self.real_name
        elif sub == "release":
            saved, self.users_saved = self.users_saved, None
            if saved is None:
                return {"released": True, "restored": None}
            self.close_settings()
            if "users-not-restored" not in self.quirks:
                self.real_name = saved
            return {"released": True, "restored": users_reading(self.real_name)}
        elif sub == "settings":
            self.open_settings("users")
            self.entry, self.entry_focused = self.shown_name(), False
            return {"pid": 900}
        elif sub in ("settings-log", "journal"):
            lines = [f"{sub} {n} " + "x" * 280 for n in range(15)]
            if sub == "journal" and "users-refused" in self.quirks:
                lines.append("accounts-daemon[700]: Not authorized")
            return {"lines": lines}
        else:
            assert sub == "read", sub
        return users_reading(self.real_name)

    def click_name(self):
        self.entry_focused = "users-no-focus" not in self.quirks

    def users_key(self, names):
        if not self.entry_focused:
            return
        if names == ("ctrl", "a"):
            self.entry = ""
        elif names == ("spc",):
            self.entry += " "
        elif names == ("ret",):
            if "users-authentication" in self.quirks:
                self.auth_dialog = True
            elif not self.quirks & {"users-ignored", "users-refused"}:
                self.real_name = self.entry
        else:
            self.entry += names[-1].upper() if names[0] == "shift" else names[-1]

    def system_nodes(self):
        nodes = [node("frame", "System", 1), node("button", "Region & Language", 20),
                 node("button", "Date & Time", 20), node("button", "Users", 20), node("button", "About", 20)]
        if "updates-row" in self.quirks:
            nodes.append(node("button", "Software Updates", 20))
        return [{**n, "toplevel": "System"} for n in nodes]

    def sharing_nodes(self):
        sidebar = ["Network", "Bluetooth", "Displays", "Sound", "Power", "Online Accounts", "Keyboard",
                   "Printers", "Accessibility", "System"]
        if "sharing-panel" in self.quirks:
            shown = "Sharing"
            rows = [node("frame", shown, 1), *[node("list item", name, 10) for name in sidebar + ["Sharing"]],
                    node("label", "File Sharing", 20)]
        else:
            shown = "Online Accounts"
            if "sharing-sidebar-row" in self.quirks:
                sidebar.append("Sharing")
            rows = [node("frame", shown, 1), *[node("list item", name, 10) for name in sidebar],
                    node("label", "Offline \u2014 unable to connect accounts", 20)]
            if "sharing-controls" in self.quirks:
                rows.append(node("label", "File Sharing", 20))
            if "sharing-no-toplevel" in self.quirks:
                return rows
        return [{**n, "toplevel": shown} for n in rows]

    def online_accounts_nodes(self):
        self.goa_reads += 1
        sidebar = ["Network", "Bluetooth", "Displays", "Sound", "Power", "Online Accounts", "Keyboard",
                   "Printers", "Accessibility", "System"]
        if "goa-late-sidebar-first" in self.quirks and self.goa_reads <= 2:
            shown = "Network"
            rows = [node("frame", "Settings", 1), *[node("list item", name, 10) for name in sidebar]]
            return [{**n, "toplevel": "Settings"} for n in rows]
        shown = "Network" if "goa-wrong-panel" in self.quirks else "Online Accounts"
        rows = [node("frame", "Settings", 1), *[node("list item", name, 10) for name in sidebar],
                node("label", "Network", 12)]
        if shown == "Online Accounts" and not ("goa-late-content" in self.quirks and self.goa_reads <= 2):
            if "goa-online" not in self.quirks:
                rows.append(node("label", "Offline \u2014 unable to connect accounts", 20))
            if "goa-your-accounts" in self.quirks:
                rows.append(node("label", "Your Accounts", 20))
            if "goa-no-connect" not in self.quirks:
                rows.append(node("label", "Connect an Account", 20))
            if "goa-never-settles" in self.quirks:
                rows.append(node("label", f"Loading {self.goa_reads % 2}", 20))
        if "goa-no-toplevel" in self.quirks:
            return rows
        return [{**n, "toplevel": "Settings"} for n in rows]

    def bluetooth_nodes(self):
        self.bt_reads += 1
        sidebar = ["Network", "Bluetooth", "Displays", "Sound", "Power", "Online Accounts", "Keyboard",
                   "Printers", "Accessibility", "System"]
        late = self.bt_reads <= 2
        rows = [node("frame", "Settings", 1), *[node("list item", name, 10) for name in sidebar]]
        if not ("bt-late-sidebar-first" in self.quirks and late):
            shown = self.bt_adapter and not ("bt-late-content" in self.quirks and late)
            on = shown and self.bt_on
            if "bt-switch-renamed" not in self.quirks:
                rows.append({**node("switch", "Enable", 15, BT_SWITCH_EXTENTS), "checked": on})
            else:
                rows.append({**node("switch", "Power", 15, BT_SWITCH_EXTENTS), "checked": on})
            if self.bt_airplane():
                rows.append(node("label", "Airplane Mode is On", 20))
                rows.append(node("button", "Turn Off Airplane Mode", 20))
            elif not on:
                rows.append(node("label", "Bluetooth Turned Off" if shown else "No Bluetooth Found", 20))
        return [{**n, "toplevel": "Settings"} for n in rows]

    def settings_nodes(self):
        """Stock Settings' panel. Sound: Tab reaches Configuration, whose list opens on the active profile."""
        self.land_arrows()
        if self.panel == "region":
            return self.region_nodes()
        if self.panel == "printers":
            return self.printers_nodes()
        if self.panel == "system":
            return self.system_nodes()
        if self.panel == "sharing":
            return self.sharing_nodes()
        if self.panel == "online-accounts":
            return self.online_accounts_nodes()
        if self.panel == "bluetooth":
            return self.bluetooth_nodes()
        if self.panel == "users":
            return [{"role": "list item", "name": "Name Name", "depth": 22, "focused": False, "extents": [0, 0, 0, 0]},
                    {"role": "text", "name": "Name", "depth": 25, "focused": self.entry_focused,
                     "extents": list(NAME_EXTENTS)}]
        if self.panel == "network":
            x, y, w, h = SWITCH_EXTENTS
            if self.late_layout:  # the panel is still moving into place on this read
                self.late_layout, y = False, y + 60
            nodes = network_panel("Connected" if self.wired else "a title no run has recorded",
                                  bool(self.wired) if self.switch_shows is None else self.switch_shows,
                                  ("button", "list item", "switch", "list")[self.settings_focus],
                                  "network-no-switch" not in self.quirks, [x, y, w, h])
            if self.switch_reverts:
                self.switch_reverts, self.switch_shows = False, None
            return nodes
        nodes = [{"role": "list item", "name": "", "depth": 4, "focused": False},
                 {"role": "label", "name": "Sound", "depth": 5, "focused": False},
                 {"role": "combo box", "name": "Output Device", "depth": 4, "focused": self.settings_focus == 1},
                 {"role": "label", "name": "Analog Output - QEMU USB Audio", "depth": 5, "focused": False}]
        if "profile-one-choice" not in self.quirks:
            nodes += [{"role": "combo box", "name": "Configuration", "depth": 4,
                       "focused": self.settings_focus == 2 and self.profile_item is None},
                      {"role": "label", "name": (self.row_shows or self.card or STEREO)["description"], "depth": 5, "focused": False}]
        nodes.append({"role": "slider", "name": "Balance", "depth": 4, "focused": self.settings_focus == 3})
        if self.profile_item is not None:
            focused, self.focus_blink = None if self.focus_blink else self.profiles[self.profile_item], False
            for profile in self.profile_tree:
                nodes += [{"role": "list item", "name": "", "depth": 6, "focused": profile is focused},
                          {"role": "label", "name": profile["description"], "depth": 7, "focused": False}]
        return nodes

    def land_arrows(self):
        """Move the list's focus by the arrow keys that have taken effect by now."""
        while self.arrows_due and self.arrows_due[0][0] <= time.monotonic():
            step = self.arrows_due.pop(0)[1]
            if self.profile_item is None:
                continue
            item = self.profile_item + step
            if "profile-unfocusable" in self.quirks and 0 <= item < len(self.profiles) \
                    and self.profiles[item] is SURROUND:
                item += step
            if 0 <= item < len(self.profiles):
                self.profile_item, self.focus_blink = item, "profile-focus-blinks" in self.quirks

    def settings_key(self, names):
        if self.panel == "users":
            return self.users_key(names)
        self.land_arrows()
        if names == ("tab",):
            self.settings_focus = (self.settings_focus + 1) % 4
        elif names in (("left",), ("right",)) and self.settings_focus == 3:
            if "balance-settings-dead" not in self.quirks:
                quiet = self.volumes[0] ** (1 / 3) + (-0.05 if names == ("right",) else 0.05)
                self.volumes[0] = max(0.0, min(quiet, self.volumes[1] ** (1 / 3))) ** 3
        elif names == ("ret",) and self.profile_item is not None:
            picked, self.profile_item = self.profiles[self.profile_item], None
            self.profile_picks.append(picked["name"])
            if "profile-ignored" in self.quirks:  # Settings shows the choice and sends nothing
                self.row_shows = picked
            elif "profile-refused" not in self.quirks:
                self.card, self.stored = picked, picked["name"]
        elif names == ("ret",) and self.settings_focus == 2:
            self.profile_item = self.profiles.index(self.card)
        elif names in (("down",), ("up",)) and self.profile_item is not None:
            self.arrows.append(names[0])
            if "profile-key-lost" in self.quirks and len(self.arrows) == 1:
                return
            delay = 2.5 if "profile-focus-very-late" in self.quirks else 1 if "profile-focus-late" in self.quirks else 0
            self.arrows_due.append((time.monotonic() + delay, 1 if names == ("down",) else -1))

    def open_settings(self, panel):
        self.panel, self.settings_focus = panel, 0
        self.windows[90] = {"id": 90, "app_id": "org.gnome.Settings", "rect": [100, 100, 900, 600], "workspace": 0,
                            "layout": "floating", "stash": None}
        self.stack.append(90)
        self.focus(90)

    def close_window(self, ident):
        if self.windows.pop(ident, None):
            self.stack.remove(ident)
            self.mru.remove(ident)
            self.focus(self.mru[0])

    def close_settings(self):
        self.close_window(91)
        self.close_window(90)
        self.settings_focus = self.profile_item = self.row_shows = None

    def balance(self, sub):
        if sub == "start":
            self.balance_saved = (max(self.volumes), self.muted)
            self.volumes, self.muted = [0.125, 0.125], False
        elif sub == "close":
            self.close_settings()
            return {"closed": True}
        elif sub == "release":
            if self.balance_saved:
                self.close_settings()
                self.volumes, self.muted = [self.balance_saved[0]] * 2, self.balance_saved[1]
            return {"released": True}
        else:
            assert sub == "read", sub
        return balance_reading(self.volumes, driver="snd_dummy" if "balance-not-hda" in self.quirks else "snd_hda_intel",
                               node=[0.125, 0.125] if "balance-node-stale" in self.quirks else None)

    def shell_volume_key(self, names):
        """audio_state.rs balanced_volume_write: one factor for every channel."""
        loudest = max(self.volumes)
        level = max(0.0, loudest ** (1 / 3) + (-0.01 if names == ("left",) else 0.01)) ** 3
        self.volumes = ([level, level] if "balance-flattened" in self.quirks
                        else [volume * level / loudest for volume in self.volumes])

    def shell_outputs(self):
        card = STEREO if "profile-shell-stale" in self.quirks else self.card
        return [HDA_OUTPUT] + (["Analog Output \u2013 QEMU USB Audio " + card["description"]] if card else [])

    def profile(self, sub, *args):
        if sub == "tree" and self.panel in ("region", "network", "system", "sharing", "online-accounts", "bluetooth") \
                and "settings-a11y-late" in self.quirks and self.panel not in self.a11y_late_served:
            self.a11y_late_served.add(self.panel)  # the first read of each panel, not just the first panel
            return {"gates_error": "RuntimeError: the application's accessibility root is not unique (0 roots)"}
        if sub == "stored":
            assert self.card is None and args == (CARD,), "read before the card is back, by its name"
            if "diagnosis-fails" in self.quirks:
                return {"gates_error": "RuntimeError: no state file"}
            if "profile-lost" in self.quirks:
                self.stored = None
            return {"stored": STEREO["name"] if "profile-store-changed" in self.quirks else self.stored}
        if sub in ("settings-log", "journal", "boot-journal"):
            assert sub != "boot-journal" or self.card is not None, "read before the card is unplugged"
            if "diagnosis-fails" in self.quirks:
                return {"gates_error": f"RuntimeError: no {sub}"}
            if "journal-hangs" in self.quirks:
                raise TimeoutError("guest agent")
            return {"lines": [f"{sub} {n} " + "x" * 180 for n in range(15)]}
        if sub == "control":
            if "diagnosis-fails" in self.quirks:
                return ["malformed"]
            before = self.card["name"]
            if "profile-refused" not in self.quirks:
                self.card = next(p for p in self.profiles if p["name"] == args[0])
                self.stored = args[0]
            return {"device": 70, "index": 2, "before": before, "error": None, "active": self.card["name"],
                    "stored": self.stored}
        if sub == "settings":
            self.open_settings("sound")
            return {"pid": 900}
        if sub == "tree":
            return {"nodes": self.settings_nodes()}
        if sub == "release":
            assert self.card is None, "the card is unplugged first"
            self.close_settings()
            return {"released": True}
        assert sub in ("read", "attach", "await")
        unread = self.quirks & {"profile-await-fails", "profile-card-gone", "profile-inactive", "profile-unread"}
        if unread and self.plugs > 1:  # after the reboot
            if sub == "await":
                return {"gates_error": "RuntimeError: the USB sound card never came up in PipeWire"}
            if "profile-unread" in unread:
                return {"gates_error": "RuntimeError: pw-dump failed"}
            if "profile-card-gone" in unread:
                return {"card": None, "default": SINK, "default_device": 40, "stored": None, "outputs": [HDA_OUTPUT]}
            if "profile-inactive" in unread:
                return {"card": {"id": 70, "name": CARD, "active": None, "profiles": list(self.profiles)},
                        "default": SINK, "default_device": 40, "stored": self.stored, "outputs": [HDA_OUTPUT]}
        if sub == "await" and "profile-no-output" in self.quirks:
            self.card = {"name": "off", "description": "Off"}
            return {"gates_error": "RuntimeError: the USB sound card never came up in PipeWire"}
        if self.card is None:
            return {"card": None, "default": SINK, "default_device": 40, "stored": self.stored, "outputs": [HDA_OUTPUT]}
        outputs = [HDA_OUTPUT, "Analog Output \u2013 QEMU USB Audio " + self.card["description"]]
        name = CARD + ".2" if "profile-renamed" in self.quirks and self.plugs > 1 else CARD
        return {"card": {"id": 70, "name": name, "active": self.card, "profiles": list(self.profiles)},
                "default": "usb", "default_device": 70, "stored": self.stored, "outputs": outputs}

    def logical_width(self):
        return round(1280 / self.scale)

    def logical_height(self):
        return round(800 / self.scale)

    def panel_controls(self):
        width = self.logical_width()
        act_x = 16 if "panel-activities-inset" in self.quirks else 3
        clk_x = round((width - 125) / 2)
        if ("panel-clock-off-100" in self.quirks and self.scale == 1.0) or (
                "panel-clock-off-125" in self.quirks and self.scale == 1.25):
            clk_x += 10
        sys_x = width - (120 if "panel-system-inset" in self.quirks else 104)
        if "panel-wrong-order" in self.quirks:
            act_x, sys_x = width - 69, 3
        return {"Activities": [act_x, 0, 66, 32], "Date and Time": [clk_x, 0, 125, 32],
                "System": [sys_x, 0, 104, 32]}

    # -- compositor ---------------------------------------------------------
    def occupied(self):
        return {w["workspace"] for w in self.windows.values()}

    def workspaces(self):
        return list(range(max(self.occupied() | {self.active}) + 2 - (1 if self.active > max(self.occupied()) else 0)))

    def shown(self, ws=None):
        ws = self.active if ws is None else ws
        return [i for i in self.stack if self.windows[i]["workspace"] == ws and i not in self.minimized]

    def focus(self, ident):
        self.focused = ident
        if ident is not None:
            self.stack = [i for i in self.stack if i != ident] + [ident]
            self.mru = [ident] + [i for i in self.mru if i != ident]

    def role_of(self, ident):
        return next((role for role, f in self.fixtures.items() if f["id"] == ident), None)

    def set_rect(self, ident, rect):
        self.windows[ident]["rect"] = list(rect)
        role = self.role_of(ident)
        if role:
            fixture = self.fixtures[role]
            fixture["size"] = list(rect[2:])
            fixture["surface"] = [rect[2] + 26, rect[3] + 26]
            fixture["maximized"] = self.windows[ident]["layout"] == "maximized"
            fixture["tiled"] = self.windows[ident]["layout"] in ("left", "right")

    def layout(self, ident, kind):
        window = self.windows[ident]
        if window["layout"] == "floating" and kind != "floating":
            window["stash"] = list(window["rect"])
        left, right = shell.half_rects(WORK)
        target = {"maximized": WORK, "left": left, "right": right}.get(kind) or window["stash"] or window["rect"]
        window["layout"] = kind
        self.set_rect(ident, target)

    def thumbnails(self):
        spaces = self.workspaces()
        if not self.overview or len(spaces) < 3 or "no-strip" in self.quirks:
            return []
        n = len(spaces)
        left = round((1280 - (n * 43 + (n - 1) * 6)) / 2)
        return [{"workspace": ws, "active": ws == self.active, "alpha": 1.0, "rect": [left + 49 * k, 102, 43, 26]}
                for k, ws in enumerate(spaces)]

    def previews(self):
        if not self.overview or self.grid_open:
            return []
        return [{"id": i, "app_id": self.windows[i]["app_id"], "rect": [80 + 190 * k, 300, 170, 110]}
                for k, i in enumerate(sorted(self.shown()))]

    def layers(self):
        rows = [{"namespace": "tuna-panel", "rect": [0, 0, self.logical_width(), 32]}]
        if self.overview:
            rows += [{"namespace": "tuna-shell-overview", "rect": [440, 40, 400, 40]},
                     {"namespace": "tuna-shell-dash", "rect": self.DASH}]
        if self.grid_open:
            rows.append({"namespace": "tuna-shell-appgrid", "rect": self.GRID})
        if self.banners():
            rows.append({"namespace": "tuna-shell-banners", "rect": self.BANNER})
        if self.osd_shown():
            rows.append({"namespace": "tuna-osd", "rect": [520, 680, 240, 61]})
        return rows

    def osd_shown(self):
        return "osd-stuck" in self.quirks and self.osd_until > 0 or time.monotonic() < self.osd_until

    def press_system(self):
        dead = ("status-gap" in self.quirks and 1236 <= self.pointer[0] <= 1244
                or "status-dead" in self.quirks or "osd-takes-press" in self.quirks and self.osd_shown())
        self.qs, self.ui_focus = not dead, 0

    def scene(self):
        windows = [{"id": i, "app_id": w["app_id"], "rect": list(w["rect"]), "workspace": w["workspace"],
                    "application_window_id": w.get("application_window_id", i)}
                   for i, w in sorted(self.windows.items())]
        output = {"name": "Virtual-1", "primary": True, "rect": [0, 0, self.logical_width(), self.logical_height()]}
        return {"windows": windows, "focused": self.focused, "minimized": sorted(self.minimized),
                "stacking": list(self.stack), "outputs": [output], "layers": self.layers(),
                "pointer_position": list(self.pointer), "overview_open": self.overview,
                "overview_progress": 1.0 if self.overview else 0.0, "overview_app_grid": self.grid_open,
                "overview_state": 2 if self.grid_open else (1 if self.overview else 0),
                "previews": self.previews(), "thumbnails": self.thumbnails(),
                "workspace_cards": [{"workspace": self.active, "active": True, "rect": [215, 152, 849, 509]}]
                if self.overview else [],
                "workspaces": self.workspaces(), "active_workspace": self.active, "session_mode": "gnome",
                "tile_preview": {"window": self.grab["id"], "rect": self.preview} if self.preview else None,
                "workspace_slide": {"in_flight": None, "history": list(self.slides[-4:])},
                "animation_slowdown": 0.8, "animations_enabled": True, "locked": False}

    def switch(self, target, carry=None):
        source = self.active
        if carry is not None:
            self.windows[carry]["workspace"] = target
        self.active = target
        self.slides.append({"from": source, "to": target, "motion": "slide", "gesture": False,
                            "duration_ms": 250.0 if "slide-unscaled" in self.quirks else 200.0,
                            "elapsed_ms": 201.0, "frames": 13, "retargets": 0, "reversed": False,
                            "velocity": None, "n": len(self.slides)})
        if "no-popup" not in self.quirks:
            self.layer_log["tuna-workspace-popup"] = {"samples": [{"rect": [540, 340, 200, 120], "t": 1.0}],
                                                       "gone": True}
            self.layer_seen.set()
        shown = self.shown()
        keep = self.focused if "focus-stays-on-empty" in self.quirks else None
        self.focused = carry if carry is not None else next((i for i in self.mru if i in shown), keep)
        if self.focused is not None:
            self.focus(self.focused)

    def touchpad(self, step):
        """tuna-vm-desktop-gates' gates-touchpad on this session: the clickpad
        comes and goes within the call."""
        if "no-uinput" in self.quirks:
            return {"gates_error": "RuntimeError: the guest kernel has no uinput module"}
        record = touchpad_records(0)[step]
        release = record["after"]["release"]
        slide = record["after"]["slide"]

        def now(**changes):
            return touchpad_sample(1.0 if self.overview else 0.0, self.active) | changes
        record["before"] = now(release=record["before"]["release"], slide=record["before"]["slide"])
        for sample in record["held"]:
            sample["workspace"] = self.active
            if "swipe-not-followed" in self.quirks:
                sample["progress"] = record["before"]["progress"]
        if step == "overview-open":
            self.overview, self.prev_focus = True, self.focused
        elif step == "overview-close":
            self.close_overview(restore=True)
        elif step == "overview-cancel" and "slow-swipe-opens" in self.quirks:
            self.overview, self.prev_focus = True, self.focused
        elif step == "workspace-next" and "swipe-no-switch" not in self.quirks:
            self.switch(self.active + 1)
        elif step == "workspace-previous" and self.active and "swipe-stays-away" not in self.quirks:
            self.switch(self.active - 1)
        self.layer_seen.clear()
        record["after"] = record["end"] = now(release=release, slide=slide)
        record["device_gone"] = "touchpad-left-behind" not in self.quirks
        return record

    def key_to_client(self, name):
        role = self.role_of(self.focused)
        if role:
            self.fixtures[role]["keys"] += 1
            if name in ("up", "down", "left", "right", "pgup", "pgdn"):
                self.fixtures[role]["nav_keys"] += 1

    def chord(self, names):
        names = tuple(names)
        if names == ("audiomute",):
            self.muted, self.osd_until = not self.muted, time.monotonic() + 1.5
            return
        if names == ("meta_l",):
            if self.overview:
                self.close_overview(restore=True)
            else:
                self.overview, self.prev_focus = True, self.focused
            return
        if self.auth_dialog and self.panel == "printers" and names != ("esc",):
            return self.password_key(names)
        if self.entry_active and self.panel == "printers" and self.focused == 91 and names[0] != "meta_l" \
                and names != ("esc",):
            keys = {("dot",): ".", ("shift", "semicolon"): ":"}
            self.address += keys.get(names, names[-1])
            return
        if self.auth_dialog or self.end_session:
            if names == ("esc",):
                self.auth_dialog = self.end_session = False
            elif names == ("ret",) and self.end_session:
                self.end_session = False  # Cancel holds the focus
            return
        if self.qs or self.date or self.banner_focus:
            return self.ui_key(names)
        if self.focused == 90 and names[0] != "meta_l":
            return self.settings_key(names)
        if self.overview and names == ("esc",):
            return self.close_overview(restore="escape-drops-focus" not in self.quirks)
        if names[0] == "meta_l" and names[-1] in ("up", "down", "left", "right") and self.focused is not None:
            if "arrows-leak" in self.quirks:
                self.key_to_client(names[-1])
            kind = self.windows[self.focused]["layout"]
            key = names[-1]
            new = {"up": "maximized", "down": "floating"}.get(key)
            if key in ("left", "right"):
                new = "floating" if kind == key else key
            return self.layout(self.focused, new)
        if names[0] == "meta_l" and names[-1] in ("pgdn", "pgup"):
            step = 1 if names[-1] == "pgdn" else -1
            target = self.active + step
            if target < 0:
                return
            return self.switch(target, carry=self.focused if "shift" in names else None)
        if names == ("meta_l", "s"):
            self.qs, self.ui_focus = True, 0
            return
        if names == ("meta_l", "v"):
            self.date, self.ui_focus, self.expanded = True, 0, False
            return
        if names == ("meta_l", "n"):
            self.banner_focus = bool(self.banners())
            return
        if names == ("alt", "tab"):
            others = [i for i in self.mru[1:] if i in self.shown()]
            if others:
                self.focus(others[0])
            return
        if len(names) == 1:
            self.key_to_client(names[0])

    def close_overview(self, restore):
        self.overview = self.grid_open = False
        shown = self.shown()
        if restore and self.prev_focus in shown:
            self.focus(self.prev_focus)
        elif restore:
            self.focus(next((i for i in self.mru if i in shown), None))
        else:  # the bug V-OVERVIEW-FOCUS catches: focus lands on another window
            self.focus(next((i for i in shown if i != self.prev_focus), None))

    # -- pointer ------------------------------------------------------------
    def window_at(self, point):
        for ident in reversed(self.shown()):
            rect = self.windows[ident]["rect"]
            border = 10 if self.role_of(ident) == "main" and "no-border" not in self.quirks else 0
            grown = [rect[0] - border, rect[1] - border, rect[2] + 2 * border, rect[3] + 2 * border]
            if inside(point, grown):
                return ident
        return None

    def password_key(self, names):
        if names == ("ctrl", "a"):
            self.password = ""
        elif names == ("ret",):
            if self.password == "tuna" and "printers-bad-password" not in self.quirks:
                self.auth_dialog = False
                if self.unlocked:
                    self.queue_added()
                self.unlocked = True
        else:
            self.password += names[-1]

    def press(self):
        self.down = True
        p = tuple(self.pointer)
        for rect, action in self.targets():
            if inside(p, rect):
                return action()
        if self.overview:
            return
        ident = self.window_at(p)
        if ident is None:
            return
        self.focus(ident)
        rect = list(self.windows[ident]["rect"])
        if self.super_held:
            self.grab = {"kind": "move", "id": ident, "start": p, "rect": rect, "snap": False}
        elif not inside(p, rect):
            edges = {"left": p[0] < rect[0], "right": p[0] >= rect[0] + rect[2],
                     "top": p[1] < rect[1], "bottom": p[1] >= rect[1] + rect[3]}
            self.grab = {"kind": "resize", "id": ident, "start": p, "rect": rect, "edges": edges}
        elif self.role_of(ident) == "main" and p[1] < rect[1] + 46 and p[0] < rect[0] + rect[2] - 200:
            self.grab = {"kind": "move", "id": ident, "start": p, "rect": rect, "snap": True}
        elif self.role_of(ident):
            self.fixtures[self.role_of(ident)]["presses"] += 1

    def motion(self):
        if self.grab is None or self.grab["kind"] == "preview":
            return
        g, p = self.grab, self.pointer
        dx, dy = round(p[0] - g["start"][0]), round(p[1] - g["start"][1])
        x, y, w, h = g["rect"]
        if g["kind"] == "move":
            if self.windows[g["id"]]["layout"] != "floating":
                self.windows[g["id"]]["layout"] = "floating"
            self.set_rect(g["id"], [x + dx, y + dy, w, h])
            left, _ = shell.half_rects(WORK)
            self.preview = None
            if g["snap"] and "no-edge-preview" not in self.quirks:
                if p[0] <= 2:
                    self.preview = left
                elif p[1] <= 34:
                    self.preview = list(WORK)
        elif g["kind"] == "resize":
            e = g["edges"]
            nx, nw = (x + dx, w - dx) if e["left"] else (x, w + dx if e["right"] else w)
            ny, nh = (y + dy, h - dy) if e["top"] else (y, h + dy if e["bottom"] else h)
            self.set_rect(g["id"], [nx, ny, nw, nh])
        elif g["kind"] == "preview":
            pass

    def release(self):
        self.down = False
        g, self.grab = self.grab, None
        if g is None:
            return
        if g["kind"] == "move" and self.preview is not None:
            ident = g["id"]
            self.windows[ident]["stash"] = g["rect"]
            self.windows[ident]["layout"] = "floating"
            kind = "maximized" if self.preview == list(WORK) else "left"
            self.windows[ident]["stash"] = list(g["rect"])
            self.windows[ident]["layout"] = kind
            self.set_rect(ident, self.preview)
        if g["kind"] == "preview":
            for t in self.thumbnails():
                if inside(self.pointer, t["rect"]):
                    self.windows[g["id"]]["workspace"] = t["workspace"]
        self.preview = None

    def targets(self):
        """Pointer targets the shell and the overview draw, screen rectangles first."""
        rows = [(self.panel_controls()["System"], self.press_system)]
        if self.panel == "network" and self.focused == 90:
            (left, top), (x, y, w, h) = self.windows[90]["rect"][:2], SWITCH_EXTENTS
            rows.append(([left + x, top + y, w, h], self.click_switch))
        if self.panel == "bluetooth" and self.focused == 90:
            (left, top), (x, y, w, h) = self.windows[90]["rect"][:2], BT_SWITCH_EXTENTS
            rows.append(([left + x, top + y, w, h], self.click_bt_switch))
        if self.panel in ("region", "printers") and self.focused == (91 if self.add_dialog else 90) \
                and not self.auth_dialog:
            left, top = self.windows[self.focused]["rect"][:2]
            wanted = self.region_targets() if self.panel == "region" else self.printers_targets()
            rows += [([left + x, top + y, w, h], action) for (x, y, w, h), action in wanted]
        if self.panel == "users" and self.focused == 90:
            (left, top), (x, y, w, h) = self.windows[90]["rect"][:2], NAME_EXTENTS
            rows.append(([left + x, top + y, w, h], self.click_name))
        for note in self.banners():
            if note.get("title") == "Sign in to Network":
                rows.append(([self.BANNER[0] + 10, self.BANNER[1] + 10, 200, 20],
                             lambda n=note: self.activate_portal(n)))
            elif note.get("action"):
                rows.append(([self.BANNER[0] + 20, self.BANNER[1] + 60, 120, 30], lambda n=note: self.invoke(n)))
        if self.overview:
            rows.append(([self.DASH[0] + 190, self.DASH[1] + 10, 40, 40], self.show_apps))
            if self.grid_open:
                for name, rect in self.grid_buttons().items():
                    rows.append(([self.GRID[0] + rect[0], self.GRID[1] + rect[1], rect[2], rect[3]],
                                 lambda name=name: self.grid_press(name)))
            for t in self.thumbnails():
                rows.append((t["rect"], lambda t=t: setattr(self, "active", t["workspace"])))
            for p in self.previews():
                rows.append((p["rect"], lambda p=p: setattr(self, "grab", {"kind": "preview", "id": p["id"]})))
        return rows

    # -- the shell's overview, grid and notifications ------------------------
    def show_apps(self):
        self.grid_open, self.page = True, 0

    def grid_apps(self):
        return sorted(self.apps)

    def pages(self):
        apps = self.grid_apps()
        return [apps[i:i + 24] for i in range(0, len(apps), 24)] or [[]]

    def grid_buttons(self):
        rows = {}
        pages = self.pages()
        if self.page + 1 < len(pages):
            rows["Next Page"] = [1220, 250, 40, 60]
        if self.page > 0:
            rows["Previous Page"] = [20, 250, 40, 60]
        for k, name in enumerate(pages[self.page]):
            rows[name] = [100 + (k % 8) * 130, 20 + (k // 8) * 130, 96, 96]
        return rows

    def grid_press(self, name):
        if name == "Next Page":
            self.page += 1
        elif name == "Previous Page":
            self.page -= 1
        elif name == self.launch_name and "grid-no-launch" not in self.quirks:
            self.overview = self.grid_open = False
            self.start("launched")

    def banners(self):
        shown = [n for n in self.notes if n["state"] == "banner"]
        return shown

    def send(self, title, urgency, action=None, body=None):
        note = {"id": self.next_note, "title": title, "body": body, "urgency": urgency,
                "action": action, "state": "list"}
        self.next_note += 1
        self.notes.append(note)
        held = (urgency == "low" and "low-banners" not in self.quirks) or \
            (self.dnd and urgency != "critical" and "dnd-leaks" not in self.quirks)
        if not held:
            note["state"] = "queued"
            self.advance()
        return note["id"]

    def start_portal(self):
        # Any leftover normal banner from an aborted earlier gate expires in 4 s.
        for note in self.notes:
            if note["state"] in ("banner", "queued"):
                note["state"] = "list"
        self.connectivity = 2
        self.portal_requests = [{"method": "GET", "path": "/nm-check", "mode": "portal", "status": 302}]
        self.portal_stopped = False
        if "portal-no-banner" not in self.quirks:
            self.send("Sign in to Network", "normal", body=self.portal_conn)
        return {"port": 41234, "uri": "http://127.0.0.1:41234/nm-check",
                "connection_path": "/org/freedesktop/NetworkManager/ActiveConnection/1",
                "connection_id": self.portal_conn, "connectivity": self.connectivity,
                "requests": list(self.portal_requests)}

    def activate_portal(self, note):
        note["state"] = "closed"
        self.banner_focus = False
        self.advance()
        if "portal-no-window" not in self.quirks:
            ident = self.next_id
            self.next_id += 1
            self.windows[ident] = {"id": ident, "app_id": shell.PORTAL_APP_ID,
                                   "rect": [240, 100, 800, 600], "workspace": self.active,
                                   "layout": "floating", "stash": None}
            self.stack.append(ident)
            self.portal_win = ident
            self.focus(ident)
        if "portal-no-redirect" not in self.quirks:
            self.portal_requests.append({"method": "GET", "path": "/portal", "mode": "portal", "status": 200})

    def online_portal(self):
        self.connectivity = 4
        if self.portal_win is not None and "portal-stays-open" not in self.quirks:
            self.close_portal_window()
        return {"connectivity": self.connectivity, "requests": list(self.portal_requests)}

    def close_portal_window(self):
        if self.portal_win is not None:
            self.windows.pop(self.portal_win, None)
            self.stack = [i for i in self.stack if i != self.portal_win]
            self.mru = [i for i in self.mru if i != self.portal_win]
            if self.focused == self.portal_win:
                self.focused = self.mru[0] if self.mru else None
            self.portal_win = None

    def stop_portal(self):
        self.portal_stopped = True
        self.connectivity = 4
        self.close_portal_window()
        for note in self.notes:
            if note.get("title") == "Sign in to Network":
                note["state"] = "closed"
        return {"stopped": [], "restored": True}

    def advance(self):
        if self.banners() and "two-banners" not in self.quirks:
            return
        for note in self.notes:
            if note["state"] == "queued":
                note["state"] = "banner"
                if "two-banners" not in self.quirks:
                    return

    def close(self, note, reason):
        self.events.append({"signal": "NotificationClosed", "args": [note["id"], reason]})
        note["state"] = "list" if reason == 1 else "closed"
        self.banner_focus = False
        self.advance()

    def invoke(self, note):
        """intake.rs invoke_action: ActionInvoked, the banner goes, history stays."""
        self.events.append({"signal": "ActionInvoked", "args": [note["id"], note["action"].split("=")[0]]})
        note["state"] = "list"
        self.banner_focus = False
        self.advance()

    def listed(self):
        return [n for n in self.notes if n["state"] in ("list", "queued", "banner")]

    def date_items(self):
        listed = self.listed()
        items = ["Previous month", "Next month"]
        if len(listed) > 1:
            items += [self.APP] + (["Collapse"] if self.expanded else [])
        items.append("Clear all notifications")
        return items

    def qs_items(self):
        if self.power_menu:
            return list(POWER_ROWS)
        return [line.split(": ", 1)[1] for line in golden_lines("quick-settings", "Top Bar")[6:]
                if not any(line.split(": ", 1)[1].startswith(a) for a in ABSENT)]

    def ui_key(self, names):
        if self.banner_focus:
            banner = self.banners()[0]
            if names == ("delete",):
                self.close(banner, 2)
            elif names == ("esc",):
                self.close(banner, 1)
            return
        items = self.qs_items() if self.qs else self.date_items()
        if names == ("tab",):
            self.ui_focus = (self.ui_focus + 1) % len(items)
        elif names == ("shift", "tab"):
            self.ui_focus = (self.ui_focus - 1) % len(items)
        elif names in (("left",), ("right",)) and items[self.ui_focus] == "Volume":
            self.shell_volume_key(names)
        elif names == ("ret",):
            item = items[self.ui_focus]
            if item == "Power Off Menu" and "users-no-power-menu" not in self.quirks:
                self.power_menu, self.ui_focus = True, 0
            elif item == "Log Out\u2026":
                self.qs = self.power_menu = False
                self.end_session = True
                self.log_outs.append("Tuna Renamed" if "users-shell-stale" not in self.quirks else "")
            elif item == "Do Not Disturb":
                self.dnd = not self.dnd
            elif item == "Open sound output menu":
                self.sound_menu = not self.sound_menu
            elif item == self.APP:
                self.expanded = True
                self.ui_focus = self.date_items().index("Collapse")
            elif item == "Clear all notifications":
                for note in self.listed():
                    note["state"] = "closed"
                self.ui_focus = self.date_items().index("Clear all notifications")
        elif names == ("esc",):
            if self.date and self.expanded:
                self.expanded = False
                self.ui_focus = self.date_items().index(self.APP)
            elif self.power_menu:
                self.power_menu, self.ui_focus = False, 0
            elif self.sound_menu:
                self.sound_menu = False
            else:
                self.qs = self.date = False

    def a11y(self, frames):
        nodes = []

        def add(frame, role, name, extents=(0, 0, 20, 20), **extra):
            nodes.append({"role": role, "name": name, "toplevel": frame, "description": "", "checked": False,
                          "focused": False, "extents": list(extents), **extra})

        def lines(stage, frame, skip=()):
            controls = self.panel_controls() if frame == "Top Bar" else {}
            for line in golden_lines(stage, frame):
                role, name = line.split(": ", 1)
                if not any(name.startswith(a) for a in skip):
                    extents = controls.get(name, (0, 0, 20, 20)) if role in ("push button", "toggle button") else (0, 0, 20, 20)
                    wired = name == "Wired" and bool(self.wired or "network-shell-stale" in self.quirks)
                    add(frame, role, name, extents=extents, checked=wired or (name == "Do Not Disturb" and self.dnd),
                        focused=self.qs and name in self.qs_items() and self.qs_items()[self.ui_focus] == name)
        if self.qs:
            lines("quick-settings", "Top Bar", ABSENT + (("Night Light",) if "qs-drops-night-light" in self.quirks else ()))
        else:
            lines("panel", "Top Bar")
        if self.qs and self.bt_adapter and "bt-no-tile" not in self.quirks:
            add("Top Bar", "toggle button", "Bluetooth", checked=self.bt_on or "bt-shell-stale" in self.quirks)
        if self.power_menu:
            for row in POWER_ROWS:
                add("Top Bar", "button", row, focused=POWER_ROWS[self.ui_focus] == row)
        if self.auth_dialog:
            add("Authentication Required", "label", "Authentication Required")
            add("Authentication Required", "text", "Password")
        if self.end_session:
            name = "tuna-test" if "users-shell-stale" in self.quirks else self.shown_name()
            add("End Session", "label", f"Log Out {name}")
            add("End Session", "label", f"{name} will be logged out automatically in 60 seconds")
        if self.qs and "printers-shell-stale" not in self.quirks:
            for name in self.queues:
                add("Top Bar", "label", name)
        if self.sound_menu:
            for name in self.shell_outputs():
                add("Top Bar", "button", name)
        if self.date:
            items = self.date_items()
            for name in ("Previous month", "Next month"):
                add("Top Bar", "button", name, focused=items[self.ui_focus] == name)
            listed = self.listed()
            if len(listed) > 1:
                add("Top Bar", "button", self.APP, focused=items[self.ui_focus] == self.APP,
                    description=f"{len(listed)} notifications, {'expanded' if self.expanded else 'collapsed'}")
                shown = listed if self.expanded else listed[-1:]
                for note in shown:
                    add("Top Bar", "label", note["title"])
                if self.expanded:
                    add("Top Bar", "button", "Collapse", focused=items[self.ui_focus] == "Collapse")
            elif listed:
                add("Top Bar", "label", listed[0]["title"])
            else:
                add("Top Bar", "label", "No Notifications")
            add("Top Bar", "button", "Clear all notifications", focused=items[self.ui_focus] == "Clear all notifications")
        if self.overview:
            hovered = any(inside(self.pointer, p["rect"]) for p in self.previews())
            for frame in ("Search", "Dash") + (("Window Previews",) if hovered else ()):
                for line in golden_lines("overview", frame):
                    role, name = line.split(": ", 1)
                    add(frame, role, name, extents=(190, 10, 40, 40) if name == "Show Apps" else (0, 0, 20, 20))
        if self.grid_open:
            add("App Grid", "frame", "App Grid", extents=(0, 0) + tuple(self.GRID[2:]))
            for k in range(len(self.pages())):
                add("App Grid", "button", f"Page {k + 1}")
            for name, rect in self.grid_buttons().items():
                add("App Grid", "button", name, extents=rect)
            # GTK reports the other pages' tiles showing too, off the layer.
            for k, page in enumerate(self.pages()):
                for i, name in enumerate(page if k != self.page else ()):
                    add("App Grid", "button", name,
                        extents=(100 + (i % 8) * 130 + 1280 * (k - self.page), 20 + (i // 8) * 130, 96, 96))
        if self.banners():
            add("Notifications", "frame", "Notifications", extents=(0, 0) + tuple(self.BANNER[2:]))
            # messageList.js: the action bin shows only expanded, which the pointer on the banner does.
            expanded = inside(self.pointer, self.BANNER) and "no-hover-expand" not in self.quirks
            for note in self.banners():
                extents = (10, 10, 200, 20) if note["title"] == "Sign in to Network" else (0, 0, 20, 20)
                # The banner is an alert named by its title.
                add("Notifications", "alert", note["title"], extents=extents)
                add("Notifications", "label", note["title"], extents=extents, focused=self.banner_focus)
                if note.get("body"):
                    add("Notifications", "label", note["body"], extents=(10, 35, 200, 20))
                if note.get("action") and expanded:
                    add("Notifications", "button", note["action"].split("=")[1], extents=(20, 60, 120, 30))
        return [n for n in nodes if not frames or n["toplevel"] in frames]

    # -- the guest probe ----------------------------------------------------
    def start(self, role):
        ident = self.next_id
        self.next_id += 1
        rect = {"main": [360, 150, 560, 360], "bystander": list(WORK), "launched": [320, 180, 640, 420]}[role]
        app = f"org.tuna.VmGates.nkey.{role}"
        self.windows[ident] = {"id": ident, "app_id": app, "rect": rect, "workspace": self.active,
                               "layout": "maximized" if role == "bystander" else "floating", "stash": None}
        self.stack.append(ident)
        self.fixtures[role] = {"role": role, "id": ident, "app_id": app, "mapped": True, "alive": True,
                               "size": rect[2:], "surface": [rect[2] + 26, rect[3] + 26], "maximized": role == "bystander",
                               "tiled": False, "presses": 0, "releases": 0, "keys": 0, "nav_keys": 0,
                               "bounds": {"menu": [378, 6, 36, 34], "entry": [24, 302, 512, 34],
                                          "minimize": [427, 0, 40, 46], "maximize": [473, 0, 40, 46],
                                          "close": [519, 0, 41, 46]} if role == "main" else {}}
        self.focus(ident)
        return {"fixture": self.view()[role], "window": {"id": ident, "app_id": app}, "scene": self.scene()}

    def view(self):
        return {role: {k: v for k, v in f.items() if k != "id"} for role, f in self.fixtures.items()}


class FakeQmp:
    def __init__(self, world):
        self.world, self.mouse = world, "QEMU Virtio Mouse"

    def keys(self, *names, hold_ms=80):
        self.world.chord(names)

    def click(self, x, y, button="left"):
        # Buttons follow QEMU's current mouse; "routing-loses-motion" is a guest that
        # has not moved the pointer yet when another device's button arrives.
        if self.mouse == "QEMU HID Tablet" or "routing-loses-motion" not in self.world.quirks:
            self.world.pointer = [float(x), float(y)]
        self.world.press()
        self.world.release()

    def cmd(self, name, **args):
        if name == "screendump":
            Path(args["filename"]).write_bytes(b"")
            return {}
        if name == "query-mice":
            return [{"name": mouse, "index": index, "absolute": index == 2, "current": mouse == self.mouse}
                    for index, mouse in ((2, "QEMU HID Tablet"), (3, "QEMU Virtio Mouse"))]
        if name == "device_add":
            assert args == {"driver": "usb-audio", "id": "tuna-vm-surround", "audiodev": "tuna-audio", "multi": True,
                            "port": "4"}
            self.world.plugs += 1
            forgot = self.world.plugs > 1 and self.world.quirks & {
                "profile-forgotten", "profile-store-changed", "profile-renamed"}
            self.world.card = next((p for p in self.world.profiles if p["name"] == self.world.stored and not forgot),
                                   STEREO)
            return {}
        if name == "device_del":
            assert args == {"id": "tuna-vm-surround"}
            self.world.card = None
            return {}
        assert name == "input-send-event", name
        events = args["events"]
        if events[0]["type"] == "abs":
            self.world.pointer = [events[0]["data"]["value"] * self.world.logical_width() / 32767,
                                  events[1]["data"]["value"] * self.world.logical_height() / 32767]
            self.world.motion()
        elif events[0]["type"] == "btn":
            self.world.press() if events[0]["data"]["down"] else self.world.release()
        elif events[0]["type"] == "key":
            self.world.super_held = events[0]["data"]["down"]
        return {}

    def frame(self, path):
        Path(path).write_bytes(b"")


class FakeAgent:
    def __init__(self, world):
        self.world, self.calls = world, []

    def run(self, action, *args, timeout=30):
        self.calls.append((action, args))
        w = self.world
        if action == "gates-state":
            return {"fixtures": w.view(), "scene": w.scene()}
        if action == "gates-start":
            return w.start(args[0])
        if action == "gates-a11y":
            return {"nodes": w.a11y(args), "visited": 100, "scene": w.scene()}
        if action == "gates-banners":
            if args[0] == "set":
                w.dnd = args[1] == "false"
            return {"show-banners": "false" if w.dnd else "true"}
        if action == "gates-appearance":
            return w.appearance(*args)
        if action == "gates-scale":
            if args[0] == "get":
                return {"scale": w.scale}
            if args[0] == "set":
                w.scale = float(args[1])
                return {"scale": w.scale}
        if action == "gates-watch-layer":
            w.layer_seen.wait(5)
            w.layer_seen.clear()
            return {"namespace": args[0], "scene": w.scene(),
                    **w.layer_log.pop(args[0], {"samples": [], "gone": False})}
        if action == "gates-notify":
            sub = args[0]
            if sub == "monitor-start":
                return {"monitor": [99]}
            if sub == "monitor-read":
                return {"events": [{"signal": "ready"}] + list(w.events)}
            if sub == "send":
                title, _body, urgency, *rest = args[2:]
                return {"id": w.send(title, urgency, rest[0] if rest else None)}
        if action == "gates-apps":
            if args[0] == "start":
                w.launch_name = f"Tuna VM Gates Zlaunch {args[1][:8]}"
                w.apps += [f"Tuna VM Gates Page {n:02d}" for n in range(1, 31)] + [w.launch_name]
                return {"launch_name": w.launch_name, "count": 31}
            return {"removed": 31}
        if action == "gates-portal":
            sub = args[0]
            if sub == "start":
                return w.start_portal()
            if sub == "status":
                return {"connectivity": w.connectivity, "requests": list(w.portal_requests), "scene": w.scene()}
            if sub == "online":
                return w.online_portal()
            if sub == "stop":
                return w.stop_portal()
        if action == "gates-sound":
            assert args[1] and timeout >= 60
            return w.sound(args[0], *args[2:])
        if action == "gates-profile":
            assert args[1] and timeout >= 60
            return w.profile(args[0], *args[2:])
        if action == "gates-balance":
            assert args[1] and timeout >= 60
            return w.balance(args[0])
        if action == "gates-network":
            assert args[1] and timeout >= 60
            return w.network(args[0])
        if action == "gates-users":
            assert args[1] and timeout >= 60
            return w.users(args[0])
        if action == "gates-region":
            assert args[1] and timeout >= 60
            return w.region_probe(args[0])
        if action == "gates-printers":
            assert args[1] and timeout >= 60
            return w.printers_probe(args[0])
        if action == "gates-updates":
            assert args[1] and timeout >= 60
            return w.updates_probe(args[0])
        if action == "gates-sharing":
            assert args[1] and timeout >= 60
            return w.sharing_probe(args[0])
        if action == "gates-online-accounts":
            assert args[1] and timeout >= 60
            return w.online_accounts_probe(args[0])
        if action == "gates-bluetooth":
            assert args[1] and timeout >= 60
            return w.bluetooth_probe(args[0])
        if action == "gates-touchpad":
            assert timeout >= 60
            return w.touchpad(*args)
        if action == "gates-stop":
            return {"confirmed": True}
        raise AssertionError(f"unexpected guest action {action}")


def accent(image_world):
    """A screendump: black, with the overview's accent ring left of the active thumbnail
    and the held tile preview filled with the accent at half opacity."""
    width, height = 1280, 800
    fills = {"blue": (53, 132, 228), "red": (230, 45, 66), "purple": (145, 65, 172)}
    tint = 60 if image_world.accent == "red" and "accent-tints-desktop" in image_world.quirks else 0
    pixels = bytearray(bytes((tint,)) * (width * height * 3))
    if image_world.preview:
        fill = fills["blue" if "accent-ignored" in image_world.quirks else image_world.accent]
        x, y, w, h = image_world.preview
        for row in range(y, y + h):
            pixels[(row * width + x) * 3:(row * width + x + w) * 3] = bytes(c // 2 for c in fill) * w
    for t in image_world.thumbnails():
        if t["active"] and "no-ring" not in image_world.quirks:
            x, y = t["rect"][0] - 2, t["rect"][1] + t["rect"][3] // 2
            pixels[(y * width + x) * 3:(y * width + x) * 3 + 3] = bytes((53, 132, 228))
    return width, height, bytes(pixels)


def run_world(quirks=(), results=None):
    world, clock, records = World(quirks), Clock(), {}
    with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
            mock.patch("time.monotonic", clock.monotonic):
        shell.run(FakeQmp(world), FakeAgent(world), out,
                  lambda name, ok, detail: records.__setitem__(name, (ok, detail)), lambda _path: accent(world))
        steps = json.loads(Path(out, "shell-gates", "steps.json").read_text())
        result = Path(out, "shell-gates", "settings-bluetooth-result.json")
        if results is not None and result.exists():
            results.update(json.loads(result.read_text()))
    return records, world, steps


class EndToEnd(unittest.TestCase):
    def test_every_gate_passes_on_a_session_that_behaves(self):
        records, world, steps = run_world()
        # The restart half records after the reboot, not here.
        self.assertEqual(set(records), set(shell.GATES) - {shell.RESTART_GATE})
        failed = {name: detail for name, (ok, detail) in records.items() if not ok}
        self.assertEqual(failed, {})
        self.assertFalse(world.dnd, "banners are back on at the end")
        self.assertTrue(world.portal_stopped, "captive portal fixture was restored")
        self.assertEqual(steps[-1]["action"], "gates-stop")
        self.assertEqual(world.accents, ["blue", "red", "blue", "purple"], "the accent is back at the end")

    def test_a_failed_accent_gate_puts_the_accent_the_window_and_the_button_back(self):
        for quirk in ("accent-ignored", "accent-tints-desktop", "accent-set-fails", "no-edge-preview"):
            with self.subTest(quirk):
                world, clock = World({quirk}), Clock()
                with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                        mock.patch("time.monotonic", clock.monotonic):
                    gates = shell.ShellGates(FakeQmp(world), FakeAgent(world), out, lambda *_: None,
                                             lambda _path: accent(world))
                    world.start("bystander")
                    ident = world.start("main")["window"]["id"]
                    before = list(world.windows[ident]["rect"])
                    with self.assertRaises(shell.GateError):
                        gates.accent_color()
                self.assertEqual(world.accent, "purple")
                self.assertFalse(world.down)
                self.assertEqual((world.windows[ident]["rect"], world.windows[ident]["layout"]), (before, "floating"))
                self.assertEqual((world.active, world.windows[ident]["workspace"]), (0, 0))

    def test_a_window_dropped_on_the_edge_is_untiled_and_carried_back(self):
        world, clock = World(), Clock()
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                mock.patch("time.monotonic", clock.monotonic):
            gates = shell.ShellGates(FakeQmp(world), FakeAgent(world), out, lambda *_: None, None)
            ident = world.start("main")["window"]["id"]
            before = list(world.windows[ident]["rect"])
            world.layout(ident, "left")
            world.windows[ident]["stash"] = [before[0] + 50, before[1] - 20, *before[2:]]
            gates.return_window(ident, before)
        rect = world.windows[ident]["rect"]
        self.assertEqual(rect[2:], before[2:])
        self.assertTrue(shell.near(rect, before))

    def test_each_gate_catches_its_own_breakage(self):
        cases = {
            "no-border": ("V-WINDOW-MOVE-RESIZE", "invisible border"),
            "arrows-leak": ("V-TILING-KEYS", "arrow press"),
            "slide-unscaled": ("V-WORKSPACE-KEYS", "not 200"),
            "no-popup": ("V-WORKSPACE-KEYS", "popup never appeared"),
            "swipe-not-followed": ("V-TOUCHPAD-SWIPE", "did not follow the held fingers"),
            "slow-swipe-opens": ("V-TOUCHPAD-SWIPE", "overview-cancel: the release left the overview"),
            "swipe-no-switch": ("V-TOUCHPAD-SWIPE", "workspace-next: workspace 0 is active, not 1"),
            "swipe-stays-away": ("V-TOUCHPAD-SWIPE", "workspace-previous: workspace 1 is active, not 0"),
            "touchpad-left-behind": ("V-TOUCHPAD-SWIPE", "still lists the emulated clickpad"),
            "no-uinput": ("V-TOUCHPAD-SWIPE", "the guest kernel has no uinput module"),
            "escape-drops-focus": ("V-OVERVIEW-FOCUS", "did not return focus"),
            "no-strip": ("V-OVERVIEW-PICKER", "thumbnails"),
            "no-ring": ("V-OVERVIEW-PICKER", "accent ring"),
            "two-banners": ("V-NOTIFY", "two banners showed at once"),
            "dnd-leaks": ("V-NOTIFY-DND", "with Do Not Disturb on"),
            "qs-drops-night-light": ("V-A11Y-TREE", "Night Light"),
            "grid-no-launch": ("V-APP-GRID", "did not launch"),
            "no-edge-preview": ("V-WINDOW-MOVE-RESIZE", "no tile preview"),
            "accent-ignored": ("V-ACCENT-COLOR", "accent-color red"),
            "accent-tints-desktop": ("V-ACCENT-COLOR", "desktop beside the preview"),
            "accent-set-fails": ("V-ACCENT-COLOR", "no gsettings"),
            "low-banners": ("V-NOTIFY", "low-urgency"),
            "no-hover-expand": ("V-NOTIFY", "never showed its action"),
            "focus-stays-on-empty": ("V-WORKSPACE-KEYS", "focus on None"),
            "portal-no-banner": ("V-CAPTIVE-PORTAL", "never posted 'Sign in to Network'"),
            "portal-no-window": ("V-CAPTIVE-PORTAL", "did not open org.gnome.Shell.PortalHelper"),
            "portal-no-redirect": ("V-CAPTIVE-PORTAL", "/portal"),
            "portal-stays-open": ("V-CAPTIVE-PORTAL", "did not close org.gnome.Shell.PortalHelper"),
            "sound-silent": ("V-SOUND-FEEDBACK", "with the module, the sink's monitor"),
            "sound-in-control": ("V-SOUND-FEEDBACK", "without the module"),
            "sound-not-shipped": ("V-SOUND-FEEDBACK", "shipped"),
            "balance-flattened": ("V-SOUND-BALANCE", "ratio"),
            "balance-settings-dead": ("V-SOUND-BALANCE", "Balance slider"),
            "balance-not-hda": ("V-SOUND-BALANCE", "not the ALSA HDA device"),
            "balance-node-stale": ("V-SOUND-BALANCE", "sink node"),
            "profile-ignored": ("V-SOUND-PROFILE", "active profile"),
            "profile-shell-stale": ("V-SOUND-PROFILE", "output list"),
        }
        for quirk, (gate, message) in cases.items():
            with self.subTest(quirk):
                records, world, _ = run_world({quirk})
                ok, detail = records[gate]
                self.assertFalse(ok, detail)
                self.assertIn(message, detail)
                # A failed gate puts the desktop back: the others still pass.
                # V-ACCENT-COLOR samples the same edge preview, so it goes with it.
                also = ["V-ACCENT-COLOR"] if quirk == "no-edge-preview" else []
                self.assertEqual([name for name, (ok, _) in records.items() if not ok], [gate, *also])
                self.assertTrue(world.portal_stopped, "captive portal fixture was restored")
                self.assertIsNone(world.card, "the USB card is unplugged")
                self.assertNotIn(90, world.windows, "Settings is closed")

    def test_report_only_gate_survives_unexpected_exceptions(self):
        good, _, _ = run_world()
        for error in (IndexError("boom"), AttributeError("boom")):
            with self.subTest(type(error).__name__):
                result = {}
                with mock.patch.object(shell.ShellGates, "settings_bluetooth", side_effect=error):
                    records, _, _ = run_world(results=result)
                self.assertEqual(records, good)
                self.assertIs(result["passed"], False)
                self.assertIn(type(error).__name__, result["detail"])

    def test_a_malformed_guest_reply_fails_only_its_own_sound_gate(self):
        good, _, _ = run_world()
        # Replies of the wrong shape: an empty list of sinks, and no mapping at all.
        no_sinks = balance_reading() | {"sink": {"defaults": [], "sinks": []}, "route": {"volumes": []}}
        for gate, method, reply in (("V-SOUND-FEEDBACK", "sound", {"packages": []}),
                                    ("V-SOUND-FEEDBACK", "sound", {**sound_identity(), "packages": None}),
                                    ("V-SOUND-BALANCE", "balance", no_sinks),
                                    ("V-SOUND-BALANCE", "balance", [])):
            with self.subTest(gate, reply=reply), \
                    mock.patch.object(World, method, lambda _world, *_args, reply=reply: reply):
                records, _, _ = run_world()
                self.assertEqual({**good, gate: None}, {**records, gate: None})
                self.assertIs(records[gate][0], False)
        for gate, method in (("V-SOUND-FEEDBACK", "sound_feedback"), ("V-SOUND-BALANCE", "sound_balance")):
            for error in (IndexError("boom"), AttributeError("boom")):
                with self.subTest(gate, error=error), mock.patch.object(shell.ShellGates, method, side_effect=error):
                    records, _, _ = run_world()
                    self.assertEqual({**records, gate: None}, {**good, gate: None})
                    self.assertEqual(records[gate], (False, f"{type(error).__name__}: boom"))

    def test_sound_feedback_is_blocking_and_always_retires_its_client(self):
        self.assertIn("V-SOUND-FEEDBACK", shell.GATES)
        self.assertNotIn("V-SOUND-FEEDBACK", shell.REPORT_ONLY_GATES)
        records, world, _ = run_world()
        self.assertIs(records["V-SOUND-FEEDBACK"][0], True)
        self.assertEqual(world.sound_plays, [("present", "wayland"), ("absent", "wayland")])
        self.assertTrue(world.sound_stopped)
        for quirk, plays in {"sound-silent": 3, "sound-in-control": 2, "sound-not-shipped": 0}.items():
            with self.subTest(quirk):
                bad_records, bad_world, _ = run_world({quirk})
                self.assertIs(bad_records["V-SOUND-FEEDBACK"][0], False)
                self.assertEqual(len(bad_world.sound_plays), plays)
                self.assertTrue(bad_world.sound_stopped)

    def profile_outcome(self, *quirks):
        """The two profile gates' records and the profile evidence; every other blocking gate passes."""
        world, clock, records = World(quirks), Clock(), {}
        self.world = world

        def record(name, ok, detail):
            self.assertNotIn(name, records, "one verdict per gate")
            records[name] = (ok, detail)
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                mock.patch("time.monotonic", clock.monotonic):
            qmp, agent = FakeQmp(world), FakeAgent(world)
            shell.run(qmp, agent, out, record, lambda _path: accent(world))
            self.assertNotIn(shell.RESTART_GATE, records, "not judged before the reboot")
            shell.run_sound_profile_restart(qmp, agent, out, record)
            text = Path(out, "shell-gates", "sound-profile.json").read_text()
            path = Path(out, "shell-gates", "sound-profile-restart.json")
            restarted = path.read_text() if path.exists() else "null"
        self.assertLess(len(restarted), 8192)
        self.restarted = json.loads(restarted)
        self.assertEqual(set(records), set(shell.GATES))
        profile, restart = ({"passed": records[name][0], "detail": records[name][1]}
                            for name in ("V-SOUND-PROFILE", "V-SOUND-PROFILE-RESTART"))
        self.assertEqual({name: ok for name, (ok, _) in records.items() if name not in
                          ("V-SOUND-PROFILE", "V-SOUND-PROFILE-RESTART")},
                         dict.fromkeys(set(shell.GATES) - {"V-SOUND-PROFILE", "V-SOUND-PROFILE-RESTART"}, True))
        self.assertIsNone(world.card, "the card is unplugged")
        self.assertNotIn(90, world.windows, "Settings is closed")
        self.assertLess(len(text), 8192)
        return profile, restart, json.loads(text)

    def test_sound_profile_is_blocking_and_survives_a_restart(self):
        for name in ("V-SOUND-PROFILE", "V-SOUND-PROFILE-RESTART"):
            self.assertIn(name, shell.GATES)
            self.assertNotIn(name, shell.REPORT_ONLY_GATES)
        profile, restart, evidence = self.profile_outcome()
        self.assertEqual((profile["passed"], restart["passed"]), (True, True), (profile, restart))
        self.assertIn("output:analog-surround-51", restart["detail"])
        self.assertNotIn("diagnosis", evidence)
        for quirk, passed, message in (("profile-one-choice", (False, False), "Configuration"),
                                       ("profile-ignored", (False, False), "active profile"),
                                       ("profile-shell-stale", (False, True), "output list"),
                                       ("profile-forgotten", (True, False), "output:analog-stereo")):
            with self.subTest(quirk):
                results = self.profile_outcome(quirk)[:2]
                self.assertEqual(tuple(r["passed"] for r in results), passed, results)
                self.assertIn(message, next(r["detail"] for r in results if not r["passed"]))

    def test_both_profile_halves_plug_the_card_into_the_same_usb_port(self):
        """The guest names a USB card after its port, so a free-port replug renames it."""
        added, cmd = [], FakeQmp.cmd

        def spy(qmp, name, **args):
            if name == "device_add":
                added.append(args.get("port"))
            return cmd(qmp, name, **args)

        with mock.patch.object(FakeQmp, "cmd", spy):
            self.profile_outcome()
        self.assertEqual(added, ["4", "4"])

    def restart_outcome(self, *quirks):
        """The restart result file, and the guest actions from the restart half on."""
        world, clock = World(quirks), Clock()
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                mock.patch("time.monotonic", clock.monotonic):
            qmp, agent = FakeQmp(world), FakeAgent(world)
            shell.run(qmp, agent, out, lambda *_: None, lambda _path: accent(world))
            start, record = len(agent.calls), mock.Mock()
            passed = shell.run_sound_profile_restart(qmp, agent, out, record)
            text = Path(out, "shell-gates", "sound-profile-restart-result.json").read_text()
        result = json.loads(text)
        self.assertIs(result["passed"], passed)
        record.assert_called_once_with("V-SOUND-PROFILE-RESTART", passed, result["detail"])
        self.assertLess(len(text), 8192, "the result stays bounded")
        self.assertIsNone(world.card, "the card is unplugged")
        return result, [(args[0], args[2:]) for action, args in agent.calls[start:] if action == "gates-profile"]

    def test_a_restart_failure_starts_with_what_happened_to_the_stored_choice(self):
        for quirk, fact in (
                ("profile-forgotten", "the stored entry was right before the plug and WirePlumber did not apply it"),
                ("profile-lost", "the stored entry was already missing before the plug"),
                ("profile-store-changed",
                 f"the stored entry was already {STEREO['name']!r} before the plug"),
                ("profile-renamed", f"the card name is {CARD + '.2'!r}, not {CARD!r} as before the reboot")):
            with self.subTest(quirk):
                result, actions = self.restart_outcome(quirk)
                self.assertIs(result["passed"], False)
                self.assertTrue(result["detail"].startswith(f"GateError: {fact}"), result["detail"])
                self.assertIn(f"runs {STEREO['name']}, not the chosen {SURROUND['name']}", result["detail"])
                self.assertEqual(result["card"], CARD + ".2" if quirk == "profile-renamed" else CARD)
                self.assertEqual((result["card_before_reboot"], result["chosen"], result["active"]),
                                 (CARD, SURROUND["name"], STEREO["name"]))
                self.assertEqual(result["stored_before_plug"],
                                 {"profile-lost": None, "profile-store-changed": STEREO["name"]}
                                 .get(quirk, SURROUND["name"]))
                self.assertIn("stored", result)
                self.assertTrue(result["journal"])
                # The state file is read before the plug.
                self.assertEqual(actions[0][0], "stored")

    def test_a_restart_failure_blames_wireplumber_only_for_a_card_read_with_another_profile(self):
        right = "GateError: the stored entry was right before the plug and "
        for quirk, fact, active in (
                ("profile-card-gone", "the card was not in PipeWire when last read", None),
                ("profile-unread", "the card could not be read", None),
                ("profile-inactive", "no active profile was read from the card", None),
                ("profile-await-fails", "the card ran the chosen profile, so the failure is something else",
                 SURROUND["name"])):
            with self.subTest(quirk):
                result, _ = self.restart_outcome(quirk)
                self.assertIs(result["passed"], False)
                self.assertTrue(result["detail"].startswith(right + fact), result["detail"])
                self.assertNotIn("WirePlumber did not apply", result["detail"])
                self.assertIn("never came up", result["detail"])
                self.assertEqual(result.get("active"), active)

    def test_a_restart_pass_records_the_card_and_no_journal(self):
        result, _ = self.restart_outcome()
        self.assertIs(result["passed"], True, result)
        self.assertEqual((result["card"], result["active"], result["stored"], result["stored_before_plug"]),
                         (CARD, SURROUND["name"], SURROUND["name"], SURROUND["name"]))
        self.assertNotIn("journal", result)

    def test_failing_restart_diagnostics_neither_raise_nor_change_the_verdict(self):
        result, _ = self.restart_outcome("diagnosis-fails")
        self.assertIs(result["passed"], True, result)
        result, _ = self.restart_outcome("diagnosis-fails", "profile-forgotten")
        self.assertTrue(result["detail"].startswith("GateError: the stored entry could not be read before the plug"),
                        result["detail"])
        self.assertIn("no boot-journal", result["journal_error"])

    def test_the_restart_evidence_tells_the_causes_of_a_lost_profile_apart(self):
        """Not stored or lost over the reboot, or stored and not applied; a pass saves the same reading."""
        for quirks, passed, stored, active in (((), True, SURROUND, SURROUND),
                                               (("profile-lost",), False, None, STEREO),
                                               (("profile-forgotten",), False, SURROUND, STEREO)):
            with self.subTest(quirks):
                profile, restart, _ = self.profile_outcome(*quirks)
                self.assertEqual((profile["passed"], restart["passed"]), (True, passed), restart)
                evidence, stored = self.restarted, stored and stored["name"]
                self.assertEqual(evidence["before_reboot"],
                                 {"card": CARD, "chosen": SURROUND["name"], "stored": SURROUND["name"]})
                self.assertEqual(evidence["login"], {"stored": stored})
                after = evidence["after"]
                self.assertEqual((after["card"]["name"], after["card"]["active"], after["stored"], after["default"]),
                                 (CARD, active, stored, "usb"))
                self.assertEqual(evidence["diagnosis"]["journal"]["lines"][-1].split(" x")[0], "boot-journal 14")
                self.assertEqual(evidence["released"], {"released": True})
                if not passed:
                    self.assertIn(f"not the chosen {SURROUND['name']}", restart["detail"])
                    self.assertIn(f"stored {SURROUND['name']} before the reboot, {stored} after the login and "
                                  f"{stored} with the card back", restart["detail"])

    def test_a_card_without_an_output_after_the_restart_is_still_read(self):
        profile, restart, _ = self.profile_outcome("profile-no-output")
        self.assertEqual((profile["passed"], restart["passed"]), (True, False))
        self.assertIn("never came up", restart["detail"])
        self.assertEqual(self.restarted["after"]["card"]["active"]["name"], "off")
        self.assertEqual(self.restarted["after"]["stored"], SURROUND["name"])
        self.assertTrue(self.restarted["diagnosis"]["journal"]["lines"])

    def test_a_failed_journal_never_changes_the_restart_verdict(self):
        for quirk, message in (("diagnosis-fails", "no boot-journal"), ("journal-hangs", "TimeoutError")):
            for quirks, passed in (((), True), (("profile-forgotten",), False)):
                with self.subTest(quirk, quirks=quirks):
                    _, restart, _ = self.profile_outcome(quirk, *quirks)
                    self.assertIs(restart["passed"], passed, restart)
                    self.assertIn(message, self.restarted["diagnosis"]["journal"]["error"])
                    self.assertEqual(self.restarted["after"]["card"]["name"], CARD)

    def test_the_restart_evidence_is_saved_when_the_release_fails(self):
        release = World.profile

        def failing(world, sub, *args):
            if sub == "release" and world.restarting:
                return {"gates_error": "RuntimeError: the USB sound card is still present"}
            world.restarting = world.restarting or sub == "stored"
            return release(world, sub, *args)
        with mock.patch.object(World, "restarting", False, create=True), \
                mock.patch.object(World, "profile", failing):
            _, restart, _ = self.profile_outcome()
        self.assertIs(restart["passed"], False)
        self.assertIn("still present", restart["detail"])
        self.assertNotIn("WirePlumber did not apply", restart["detail"])
        self.assertEqual(self.restarted["after"]["card"]["active"], SURROUND)

    def test_the_configuration_target_is_surround_51_or_else_the_first_other_profile(self):
        for quirks, target in (((), SURROUND), (("profile-no-51",), SURROUND_50)):
            with self.subTest(target["name"]):
                profile, _, evidence = self.profile_outcome(*quirks)
                self.assertIs(profile["passed"], True, profile)
                self.assertEqual(evidence["chosen"], target["name"])
                choice = evidence["choice"]
                self.assertEqual((choice["focused"], choice["target"]), (STEREO["description"], target))
                self.assertIn(target["description"], choice["offered"])
                self.assertEqual((choice["after_return"]["closed"], choice["after_return"]["row"]),
                                 (True, target["description"]))

    def test_the_configuration_walk_reaches_its_target_by_the_focus_alone(self):
        for quirks, arrows in ((("profile-many", "profile-tree-order"), ["down"] * 4),
                               (("profile-key-lost",), ["down"] * 3),
                               (("profile-many", "profile-focus-late"), ["down"] * 4),
                               (("profile-many", "profile-focus-blinks"), ["down"] * 4),
                               # Two keys without an answer at the end of the list, then the other way.
                               (("profile-above",), ["down"] * 2 + ["up"] * 2),
                               (("profile-above", "profile-tree-order"), ["down"] * 2 + ["up"] * 2)):
            with self.subTest(quirks):
                profile, restart, evidence = self.profile_outcome(*quirks)
                self.assertEqual((profile["passed"], restart["passed"]), (True, True), (profile, restart))
                self.assertEqual(self.world.arrows, arrows)
                self.assertEqual(self.world.profile_picks, [SURROUND["name"]])
                self.assertEqual(evidence["chosen"], SURROUND["name"])
                walk = evidence["choice"]["walk"]
                # After a key that seemed lost, the target is looked at once more.
                keys = arrows + (["wait"] if len(arrows) != self.world.profiles.index(SURROUND) else [])
                self.assertEqual([step.split(": ")[0] for step in walk], keys)
                self.assertEqual(walk[-1], f"{keys[-1]}: {SURROUND['description']}")

    def test_no_return_while_a_late_key_still_moves_the_focus_off_the_target(self):
        # Every key takes longer than the walk waits, so one is always still under way.
        profile, _, evidence = self.profile_outcome("profile-many", "profile-focus-very-late")
        self.assertIs(profile["passed"], False)
        self.assertEqual(self.world.profile_picks, [])
        walk = evidence["choice"]["walk"]
        self.assertIn(f"down: {SURROUND['description']}", walk)
        self.assertIn(f"wait: {SURROUND_71['description']}", walk)
        self.assertLessEqual(len(self.world.arrows), 2 * len(self.world.profiles) + 4)

    def test_a_focused_target_needs_no_arrow_key(self):
        gates = shell.ShellGates.__new__(shell.ShellGates)
        gates.qmp = mock.Mock()
        target = SURROUND["description"]
        self.assertEqual(gates.walk_configuration(target, {"offered": [target], "focused": target}, set()),
                         (True, [target]))
        gates.qmp.keys.assert_not_called()

    def test_a_target_whose_focus_is_gone_again_is_not_reached(self):
        gates = shell.ShellGates.__new__(shell.ShellGates)
        gates.qmp, target = mock.Mock(), SURROUND["description"]
        choice = {"offered": [STEREO["description"], target], "focused": STEREO["description"]}
        # The first key moves nothing, the second reaches the target, then the list has no focus any more.
        readings = [STEREO["description"], target] + [None] * 20
        with mock.patch.object(gates, "next_focus", side_effect=readings):
            reached, visited = gates.walk_configuration(target, choice, set())
        self.assertIs(reached, False)
        self.assertEqual(visited, [STEREO["description"], target])
        self.assertEqual(choice["walk"][2], "wait: (no focused item)")
        self.assertLessEqual(gates.qmp.keys.call_count, 8)

    def test_an_unreachable_target_fails_within_its_bound_and_is_diagnosed(self):
        for quirks, verdict in (((), "PipeWire accepted the same profile set directly"),
                                (("profile-refused",), "PipeWire did not take the same profile set directly"),
                                (("diagnosis-fails",), "the direct control gave no answer")):
            with self.subTest(quirks):
                profile, restart, evidence = self.profile_outcome("profile-many", "profile-unfocusable", *quirks)
                self.assertEqual((profile["passed"], restart["passed"]), (False, False))
                self.assertIn("not run", restart["detail"])
                self.assertEqual(self.world.profile_picks, [], "Return is pressed on no other item")
                choice, detail = evidence["choice"], profile["detail"]
                self.assertLessEqual(len(self.world.arrows), 2 * len(choice["offered"]) + 4)
                self.assertEqual([step.split(": ")[0] for step in choice["walk"]], self.world.arrows)
                self.assertNotIn("after_return", choice)
                self.assertNotIn("chosen", evidence)
                down = [p["description"] for p in (STEREO, SURROUND_40, SURROUND_41, SURROUND_50, SURROUND_71)]
                self.assertIn(f"never focused '{SURROUND['description']}'", detail)
                self.assertIn(f"last focused item is '{STEREO['description']}'", detail)
                self.assertIn(f"visited {down + down[-2::-1]}", detail)
                self.assertIn("Return was not pressed", detail[:400])
                self.assertIn(verdict, detail[:400])
                self.assertEqual(set(evidence["diagnosis"]), {"settings_log", "journal", "control"})
                if not quirks:
                    self.assertEqual(evidence["diagnosis"]["control"]["active"], SURROUND["name"])

    def test_an_unchanged_profile_is_diagnosed_and_stays_failed(self):
        for quirk, row, active, verdict in (
                ("profile-ignored", SURROUND, SURROUND, "PipeWire accepted the same profile set directly"),
                ("profile-refused", STEREO, STEREO, "PipeWire did not take the same profile set directly")):
            with self.subTest(quirk):
                profile, restart, evidence = self.profile_outcome(quirk)
                self.assertEqual((profile["passed"], restart["passed"]), (False, False))
                self.assertIn("not run", restart["detail"])
                self.assertIsNone(self.restarted, "nothing was read after the reboot")
                self.assertNotIn("chosen", evidence)
                # The lane's own annotation keeps 400 characters of a detail.
                self.assertIn(f"the Configuration row showed '{row['description']}'", profile["detail"][:400])
                self.assertIn(verdict, profile["detail"][:400])
                self.assertIn("active profile", profile["detail"])
                diagnosis = evidence["diagnosis"]
                self.assertEqual(diagnosis["control"]["active"], active["name"])
                self.assertEqual(diagnosis["settings_log"]["lines"][-1].split(" x")[0], "settings-log 14")
                self.assertEqual(diagnosis["journal"]["lines"][-1].split(" x")[0], "journal 14")

    def test_a_failed_diagnosis_never_hides_the_original_failure(self):
        profile, restart, evidence = self.profile_outcome("profile-ignored", "diagnosis-fails")
        self.assertEqual((profile["passed"], restart["passed"]), (False, False))
        self.assertIn("the direct control gave no answer", profile["detail"])
        self.assertIn("active profile", profile["detail"])
        self.assertIn("no journal", evidence["diagnosis"]["journal"]["error"])

    def test_a_half_formed_diagnosis_still_gives_a_sentence(self):
        for shown, control, message in (
                (None, {"error": "x"}, "Return was not pressed"),
                ({"error": "x"}, {"active": STEREO["name"]}, "could not be read after Return"),
                ({"closed": False, "row": None}, {"error": "x"}, "with its list still open"),
                ({"closed": True, "row": "x"}, {"active": SURROUND["name"], "before": SURROUND["name"]}, "changed late")):
            with self.subTest(message):
                self.assertIn(message, shell.profile_conclusion(shown, control, SURROUND))
        shell.bounded_profile_evidence({"changed": {"card": None}, "diagnosis": {"journal": {"lines": None}}})

    def test_profile_evidence_is_cut_from_the_logs_and_keeps_the_facts(self):
        evidence = {"start": {"card": {"profiles": [STEREO] * 12}}, "changed": {"card": {"profiles": [STEREO] * 12}},
                    "chosen": "x", "diagnosis": {"settings_log": {"lines": ["\u2013" * 200] * 15},
                                                 "journal": {"lines": ["j" * 200] * 15}, "control": {"active": "y"}}}
        kept = shell.bounded_profile_evidence(evidence)
        self.assertLessEqual(len(json.dumps(kept, indent=2)), shell.PROFILE_EVIDENCE_BYTES)
        self.assertEqual((kept["chosen"], kept["diagnosis"]["control"]), ("x", {"active": "y"}))
        self.assertEqual(len(kept["start"]["card"]["profiles"]), 12)
        self.assertTrue(kept["diagnosis"]["journal"]["lines"])
        self.assertEqual(len(evidence["diagnosis"]["journal"]["lines"]), 15, "the original is untouched")

    def test_sound_balance_is_blocking_and_restores_the_sink(self):
        def outcome(quirk=None):
            world, clock, records = World({quirk} if quirk else ()), Clock(), {}
            initial = (list(world.volumes), world.muted)
            with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                    mock.patch("time.monotonic", clock.monotonic):
                agent = FakeAgent(world)
                shell.run(FakeQmp(world), agent, out,
                          lambda name, ok, detail: records.__setitem__(name, (ok, detail)), lambda _path: accent(world))
                evidence = json.loads(Path(out, "shell-gates", "sound-balance.json").read_text())
            self.assertEqual((world.volumes, world.muted), initial, "the level and mute state are back, balanced")
            self.assertFalse(world.qs, "quick settings is closed")
            self.assertNotIn(90, world.windows, "Settings is closed")
            # V-SOUND-PROFILE's USB card is plugged in only after this gate is done.
            actions = [(action, *args[:1]) for action, args in agent.calls]
            self.assertLess(actions.index(("gates-balance", "release")), actions.index(("gates-profile", "attach")))
            return records["V-SOUND-BALANCE"], evidence
        self.assertIn("V-SOUND-BALANCE", shell.GATES)
        self.assertNotIn("V-SOUND-BALANCE", shell.REPORT_ONLY_GATES)
        (passed, detail), evidence = outcome()
        self.assertIs(passed, True, detail)
        self.assertLess(evidence["balanced"]["route"]["volumes"][0], evidence["balanced"]["route"]["volumes"][1])
        self.assertLess(max(evidence["final"]["route"]["volumes"]), max(evidence["balanced"]["route"]["volumes"]))
        for quirk, message in (("balance-flattened", "ratio"), ("balance-settings-dead", "Balance slider"),
                               ("balance-not-hda", "not the ALSA HDA device"), ("balance-node-stale", "sink node")):
            with self.subTest(quirk):
                (passed, detail), evidence = outcome(quirk)
                self.assertIs(passed, False)
                self.assertIn(message, detail)
                self.assertEqual(evidence["released"], {"released": True})

    def network_outcome(self, *quirks):
        """V-SETTINGS-NETWORK's result and evidence, and the guest actions; the blocking gates all pass."""
        world, clock, records = World(quirks), Clock(), {}
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                mock.patch("time.monotonic", clock.monotonic):
            qmp, agent = FakeQmp(world), FakeAgent(world)
            shell.run(qmp, agent, out, lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                      lambda _path: accent(world))
            network_ok, network_detail = records.pop("V-SETTINGS-NETWORK")
            # Gating: the verdict is the lane record, and no result file is written.
            result = {"passed": network_ok, "detail": network_detail}
            evidence = json.loads(Path(out, "shell-gates", "settings-network.json").read_text())
            self.assertFalse(Path(out, "shell-gates", "settings-network-result.json").exists())
            frames = sorted(path.stem for path in Path(out, "shell-gates").glob("settings-network*.png"))
            self.assertTrue(shell.run_sound_profile_restart(qmp, agent, out, mock.Mock()),
                            "the restart half still works")
        self.assertEqual({name: ok for name, (ok, _) in records.items()},
                         dict.fromkeys(set(shell.GATES) - {shell.RESTART_GATE, "V-SETTINGS-NETWORK"}, True))
        self.assertFalse(world.qs, "quick settings is closed")
        self.assertNotIn(90, world.windows, "Settings is closed")
        self.assertIsNone(world.wired_saved, "the release action ran")
        return world, result, evidence, frames, [(action, *args[:1]) for action, args in agent.calls]

    def test_settings_network_is_blocking_and_runs_after_every_other_shell_gate(self):
        self.assertIn("V-SETTINGS-NETWORK", shell.GATES)
        self.assertNotIn("V-SETTINGS-NETWORK", shell.REPORT_ONLY_GATES)
        world, result, evidence, frames, actions = self.network_outcome()
        self.assertIs(result["passed"], True, result)
        self.assertEqual(world.wired, WIRED)
        self.assertLess(actions.index(("gates-profile", "release")), actions.index(("gates-network", "start")))
        self.assertEqual((evidence["start"]["state"], evidence["off"]["state"], evidence["on"]["state"]),
                         (100, 30, 100))
        self.assertEqual(evidence["on"]["connection"], WIRED)
        self.assertEqual(frames, ["settings-network-off", "settings-network-on"])
        self.assertNotIn("failure", evidence)
        self.assertNotIn("diagnosis", evidence)
        self.assertEqual([(press["wanted"], press["before"]["checked"], press["after"]["checked"])
                          for press in evidence["presses"]], [("off", True, False), ("on", False, True)])

    def test_settings_network_waits_for_settings_to_join_the_accessibility_bus(self):
        """The first tree read after Settings opens may find no accessibility root yet."""
        world, result, evidence, _, _ = self.network_outcome("settings-a11y-late")
        self.assertIs(result["passed"], True, result)
        self.assertIn("network", world.a11y_late_served, "the late-bus read was served")
        self.assertNotIn("failure", evidence)

    def test_every_failed_step_is_named_and_diagnosed(self):
        for quirk, step, presses in (
                ("network-no-switch", "click the switch off", 0),
                ("network-settings-dead", "NetworkManager follows off", 1),
                ("network-shell-stale", "the shell's tile follows off", 1),
                ("network-wrong-connection", "NetworkManager follows on", 2)):
            with self.subTest(quirk):
                _, _, evidence, frames, _ = self.network_outcome(quirk)
                self.assertEqual(evidence["step"], step)
                self.assertEqual(len(evidence.get("presses", [])), presses)
                self.assertIn("reason", evidence["diagnosis"]["reading"])
                self.assertTrue(evidence["diagnosis"]["journal"]["lines"])
                self.assertIn("settings-network-failed", frames)
                self.assertLessEqual(len(json.dumps(evidence, indent=2)), 6000)

    def test_a_switch_that_moves_and_goes_back_is_told_from_one_that_never_moved(self):
        _, result, evidence, _, _ = self.network_outcome("network-reverted")
        self.assertIn("the switch read off after the click and then went back to on", result["detail"])
        self.assertIs(evidence["presses"][0]["after"]["checked"], False)
        self.assertIs(evidence["diagnosis"]["switch"]["checked"], True)

    def test_a_switch_that_cannot_be_read_after_the_click_does_not_fail_the_gate(self):
        read = shell.ShellGates.settings_tree

        def tree(gates):
            if gates.qmp.world.clicks and not failed:
                failed.append(True)
                raise RuntimeError("no tree")
            return read(gates)
        failed = []
        with mock.patch.object(shell.ShellGates, "settings_tree", tree):
            _, result, evidence, _, _ = self.network_outcome()
        self.assertIs(result["passed"], True, result)
        self.assertIn("no tree", evidence["presses"][0]["after"]["error"])

    def test_settings_network_names_each_breakage_and_restores_the_connection(self):
        for quirk, message in (("network-settings-dead", "state 100, not disconnected (30)"),
                               ("network-shell-stale", "Wired tile did not turn off"),
                               ("network-wrong-connection", "not the saved 'Wired connection 1'"),
                               ("network-no-switch", "no switch in its Wired group")):
            with self.subTest(quirk):
                world, result, evidence, _, _ = self.network_outcome(quirk)
                self.assertIs(result["passed"], False)
                self.assertIn(message, result["detail"])
                self.assertIn(message, evidence["failure"])
                self.assertEqual(world.wired, WIRED, "the saved connection is back")
                self.assertEqual(evidence["released"]["restored"], network_reading())

    def test_the_switch_is_clicked_once_off_and_once_on_at_its_place_on_screen(self):
        # Settings' window is at 100,100 in this world; the switch is window-relative.
        for quirks in ((), ("network-late-layout",)):
            with self.subTest(quirks):
                world, result, evidence, _, _ = self.network_outcome(*quirks)
                self.assertIs(result["passed"], True, result)
                self.assertFalse(world.late_layout)
                self.assertEqual(len(world.clicks), 2, "no click missed the switch or came twice")
                for press in evidence["presses"]:
                    self.assertEqual((press["point"], press["window"], press["extents"]),
                                     ([914, 236], [100, 100, 900, 600], SWITCH_EXTENTS))

    def test_a_device_that_ignores_the_switch_leaves_the_diagnostics(self):
        for quirk, checked, fact in (
                ("network-settings-dead", True,
                 "the switch still reads on, with the focus on button 'Add Ethernet Connection'"),
                ("network-refused", False, "refused: Not authorized to deactivate connections")):
            with self.subTest(quirk):
                world, result, evidence, frames, actions = self.network_outcome(quirk)
                self.assertTrue(result["detail"].startswith(f"GateError: {fact}"), result["detail"])
                self.assertIn("state 100, not disconnected (30)", evidence["failure"])
                self.assertEqual(world.wired, WIRED)
                self.assertEqual(evidence["released"]["restored"], network_reading())
                diagnosis = evidence["diagnosis"]
                self.assertEqual((diagnosis["wanted"], diagnosis["states"]), ("off", [100]))
                self.assertEqual(diagnosis["switch"], {"checked": checked, "name": "Connected",
                                                       "focused": False, "focus": "button 'Add Ethernet Connection'"})
                self.assertEqual(evidence["presses"][-1]["point"], [914, 236])
                self.assertEqual(diagnosis["session"]["pid"], 900)
                self.assertTrue(diagnosis["settings_log"]["lines"])
                self.assertTrue(diagnosis["journal"]["lines"])
                self.assertIn("settings-network-failed", frames)
                self.assertLessEqual(len(json.dumps(evidence, indent=2)), 6000)
                self.assertLess(actions.index(("gates-network", "session")), actions.index(("gates-network", "release")))

    def test_an_error_while_diagnosing_keeps_the_first_failure(self):
        world, result, evidence, _, _ = self.network_outcome("network-settings-dead", "diagnosis-fails")
        self.assertIn("state 100, not disconnected (30)", result["detail"])
        self.assertIn("no journal", evidence["diagnosis"]["journal"]["error"])
        self.assertEqual((world.wired, evidence["released"]["restored"]), (WIRED, network_reading()))
        with mock.patch.object(shell, "network_conclusion", side_effect=KeyError("broken")):
            world, result, evidence, _, _ = self.network_outcome("network-settings-dead")
        self.assertTrue(result["detail"].startswith("GateError: NetworkManager reports"), result["detail"])
        self.assertEqual((world.wired, evidence["released"]["restored"]), (WIRED, network_reading()))

    def test_a_connection_that_does_not_come_back_fails_the_gate(self):
        _, result, evidence, _, _ = self.network_outcome("network-wrong-connection", "network-not-restored")
        self.assertIs(result["passed"], False)
        self.assertIn("the saved connection was not restored", result["detail"])
        self.assertIn("not the saved", evidence["failure"], "the first failure stays in the evidence")

    def users_outcome(self, *quirks, real_name=""):
        """V-SETTINGS-USERS' result and evidence; the other blocking gates all pass."""
        world, clock, records = World(quirks), Clock(), {}
        world.real_name = real_name
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                mock.patch("time.monotonic", clock.monotonic):
            agent = FakeAgent(world)
            shell.run(FakeQmp(world), agent, out,
                      lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                      lambda _path: accent(world))
            # Gating: the verdict is the lane record, and no result file is written.
            users_ok, users_detail = records.pop("V-SETTINGS-USERS")
            result = {"passed": users_ok, "detail": users_detail}
            evidence = json.loads(Path(out, "shell-gates", "settings-users.json").read_text())
            self.assertFalse(Path(out, "shell-gates", "settings-users-result.json").exists())
        self.assertEqual({name: ok for name, (ok, _) in records.items()},
                         dict.fromkeys(set(shell.GATES) - {shell.RESTART_GATE, "V-SETTINGS-USERS"}, True))
        self.assertFalse(world.qs or world.power_menu or world.end_session or world.auth_dialog, "all closed")
        self.assertNotIn(90, world.windows, "Settings is closed")
        self.assertIsNone(world.users_saved, "the release action ran")
        return world, result, evidence, [(action, *args[:1]) for action, args in agent.calls]

    def test_settings_users_renames_by_the_name_row_and_the_log_out_dialog_follows(self):
        self.assertIn("V-SETTINGS-USERS", shell.GATES)
        self.assertNotIn("V-SETTINGS-USERS", shell.REPORT_ONLY_GATES)
        for original in ("", "Test User"):
            with self.subTest(original):
                world, result, evidence, actions = self.users_outcome(real_name=original)
                self.assertIs(result["passed"], True, result)
                self.assertEqual(evidence["renamed"]["real_name"], "Tuna Renamed")
                self.assertEqual(evidence["dialog"], "Log Out Tuna Renamed")
                self.assertEqual(world.log_outs, ["Tuna Renamed"], "one dialog, cancelled")
                self.assertEqual(world.real_name, original, "the original name is back")
                self.assertLess(actions.index(("gates-users", "release")), actions.index(("gates-network", "start")))

    def test_settings_users_names_each_breakage_and_restores_the_name(self):
        for quirk, message in (
                ("users-authentication", "could not be edited without authentication"),
                ("users-refused", "refused: accounts-daemon[700]: Not authorized"),
                ("users-ignored", "RealName stayed '' after Return"),
                ("users-no-focus", "did not take the keyboard focus"),
                ("users-no-power-menu", "Power Off Menu did not open"),
                ("users-shell-stale", "did not name 'Tuna Renamed'; it shows ['Log Out tuna-test']")):
            with self.subTest(quirk):
                world, result, evidence, _ = self.users_outcome(quirk)
                self.assertIs(result["passed"], False)
                self.assertIn(message, result["detail"])
                self.assertIn(message, evidence["failure"])
                self.assertEqual(world.real_name, "")
                self.assertLessEqual(len(json.dumps(evidence, indent=2)), 6000)

    def test_a_name_that_does_not_come_back_fails_the_gate(self):
        _, result, _, _ = self.users_outcome("users-not-restored")
        self.assertIs(result["passed"], False)
        self.assertIn("the original name was not restored", result["detail"])

    def settings_outcome(self, report, *quirks, region=""):
        """A Settings gate's result, evidence and dumps; the blocking gates all pass."""
        world, clock, records = World(quirks), Clock(), {}
        world.region = region
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                mock.patch("time.monotonic", clock.monotonic):
            agent = FakeAgent(world)
            shell.run(FakeQmp(world), agent, out,
                      lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                      lambda _path: accent(world))
            gate = f"V-{report.upper()}"
            if gate == "V-SETTINGS-BLUETOOTH":
                result = json.loads(Path(out, "shell-gates", f"{report}-result.json").read_text())
            else:
                # Gating: the verdict is the lane record, and no result file is written.
                passed, detail = records.pop(gate)
                result = {"passed": passed, "detail": detail}
                self.assertFalse(Path(out, "shell-gates", f"{report}-result.json").exists())
            evidence = json.loads(Path(out, "shell-gates", f"{report}.json").read_text())
            dumps = {path.name: json.loads(path.read_text())
                     for path in Path(out, "shell-gates").glob(f"{report}-*tree.json")}
        self.assertEqual({name: ok for name, (ok, _) in records.items()},
                         dict.fromkeys(set(shell.GATES) - {shell.RESTART_GATE, gate}, True))
        self.assertFalse(world.auth_dialog, "the prompt is cancelled")
        self.assertNotIn(90, world.windows, "Settings is closed")
        self.assertNotIn(91, world.windows, "its Add Printer dialog is closed")
        order = [(action, *args[:1]) for action, args in agent.calls]
        self.assertLess(order.index((f"gates-{report.removeprefix('settings-').replace('printer-add', 'printers')}",
                                     "release")),
                        order.index(("gates-network", "start")), "Network stays last")
        return world, result, evidence, dumps

    def test_settings_region_picks_a_format_and_restores_it(self):
        self.assertIn("V-SETTINGS-REGION", shell.GATES)
        self.assertNotIn("V-SETTINGS-REGION", shell.REPORT_ONLY_GATES)
        for quirks, clicks in (((), 1), (("region-click-lost",), 2)):
            with self.subTest(quirks):
                world, result, evidence, _ = self.settings_outcome("settings-region", *quirks)
                self.assertIs(result["passed"], True, result)
                self.assertIn("next login", result["detail"])
                self.assertEqual(evidence["chosen"]["region"], "de_DE.UTF-8")
                self.assertIn("Germany", evidence["page"])
                self.assertEqual((world.region, world.row_clicks), ("", clicks))

    def test_settings_region_names_each_breakage_and_restores_the_format(self):
        for quirk, message in (("region-dead-row", "never opened after 3 clicks"),
                               ("region-select-ignored", "region stayed ''"),
                               ("region-not-restored", "was not restored")):
            with self.subTest(quirk):
                world, result, _, dumps = self.settings_outcome("settings-region", quirk)
                self.assertIs(result["passed"], False)
                self.assertIn(message, result["detail"])
                if quirk != "region-not-restored":
                    self.assertEqual(world.region, "")
                    self.assertTrue(dumps["settings-region-tree.json"]["settings"]["nodes"])

    def test_settings_printer_add_adds_the_loopback_queue_and_removes_it(self):
        self.assertIn("V-SETTINGS-PRINTER-ADD", shell.GATES)
        self.assertNotIn("V-SETTINGS-PRINTER-ADD", shell.REPORT_ONLY_GATES)
        for quirks in ((), ("printers-second-prompt",)):
            with self.subTest(quirks):
                world, result, evidence, _ = self.settings_outcome("settings-printer-add", *quirks)
                self.assertIs(result["passed"], True, result)
                self.assertIn(FAKE_QUEUE, result["detail"])
                self.assertEqual(world.printer_clicks, ["unlock", "add", "queue"])
                self.assertEqual(world.address, FAKE_ADDRESS)
                self.assertEqual(list(evidence["added"]), [FAKE_QUEUE])
                self.assertEqual(evidence["released"]["queues_left"], [])
                self.assertEqual(world.queues, {})

    def test_settings_printer_add_names_each_breakage_and_removes_the_queue(self):
        for quirk, message in (("printers-no-device", "showed no printer"),
                               ("printers-add-fails", "CUPS has no queue"),
                               ("printers-shell-stale", "Printers tile never named"),
                               ("printers-queue-stuck", "was not removed")):
            with self.subTest(quirk):
                world, result, evidence, dumps = self.settings_outcome("settings-printer-add", quirk)
                self.assertIs(result["passed"], False)
                self.assertIn(message, result["detail"])
                if quirk != "printers-queue-stuck":
                    self.assertEqual(world.queues, {})
                    self.assertIn("settings-printer-add-tree.json", dumps)

    def test_settings_printer_add_types_only_into_the_dialog_of_settings(self):
        """A gnome-control-center window that is not Settings' own dialog gets no click."""
        world, result, _, _ = self.settings_outcome("settings-printer-add", "printers-foreign-dialog")
        self.assertIn("Settings never took the focus", result["detail"])
        self.assertEqual((world.address, world.queues), ("", {}))

    def test_settings_printer_add_names_a_failed_unlock(self):
        for quirk, message in (("printers-no-polkit", "showed no Authentication Required"),
                               ("printers-bad-password", "stayed up after the password")):
            with self.subTest(quirk):
                world, result, evidence, dumps = self.settings_outcome("settings-printer-add", quirk)
                self.assertIn(message, result["detail"])
                self.assertNotIn("unlocked", evidence)
                self.assertEqual(world.printer_clicks, ["unlock"])
                self.assertIn("settings-printer-add-tree.json", dumps)

    def test_settings_region_waits_for_settings_to_join_the_accessibility_bus(self):
        world, result, _, _ = self.settings_outcome("settings-region", "settings-a11y-late")
        self.assertIs(result["passed"], True, result)

    def test_settings_updates_asserts_no_row_and_absent_services(self):
        self.assertIn("V-SETTINGS-UPDATES", shell.GATES)
        self.assertNotIn("V-SETTINGS-UPDATES", shell.REPORT_ONLY_GATES)
        for quirks in ((), ("settings-a11y-late",)):
            with self.subTest(quirks):
                world, result, evidence, _ = self.settings_outcome("settings-updates", *quirks)
                self.assertIs(result["passed"], True, result)
                self.assertIn("app-owned", result["detail"])
                self.assertIn("no Software Updates row", result["detail"])
                self.assertIn("app-owned", evidence["disposition"])
                self.assertEqual(evidence["buses"]["system"]["activatable"], ["org.freedesktop.Accounts"])
                self.assertEqual(evidence["buses"]["session"]["activatable"], ["org.freedesktop.Notifications"])
                self.assertIsNone(evidence["buses"]["system"]["owners"]["org.freedesktop.PackageKit"])
                self.assertIsNone(evidence["buses"]["session"]["owners"]["org.gnome.Software"])
                if "settings-a11y-late" in quirks:
                    self.assertIn("system", world.a11y_late_served)

    def test_settings_updates_names_each_breakage(self):
        for quirk, message in (
                ("updates-row", "Software Updates row"),
                ("updates-packagekit-owned", "org.freedesktop.PackageKit is owned on the system bus"),
                ("updates-packagekit-pid-none", "org.freedesktop.PackageKit is owned on the system bus ({'pid': None})"),
                ("updates-packagekit-activatable", "org.freedesktop.PackageKit is activatable on the system bus"),
                ("updates-software-owned", "org.gnome.Software is owned on the session bus"),
                ("updates-software-activatable", "org.gnome.Software is activatable on the session bus"),
                ("updates-omitted-service", "the session bus reading omitted org.gnome.Software"),
                ("updates-missing-bus", "the session bus reading is missing owners or activatable names")):
            with self.subTest(quirk):
                _, result, evidence, dumps = self.settings_outcome("settings-updates", quirk)
                self.assertIs(result["passed"], False)
                self.assertIn(message, result["detail"])
                self.assertIn(message, evidence["failure"])
                self.assertIn("settings-updates-tree.json", dumps)

    def test_settings_sharing_asserts_hidden_panel_and_absent_prerequisites(self):
        self.assertIn("V-SETTINGS-SHARING", shell.GATES)
        self.assertNotIn("V-SETTINGS-SHARING", shell.REPORT_ONLY_GATES)
        for quirks in ((), ("settings-a11y-late",)):
            with self.subTest(quirks):
                world, result, evidence, _ = self.settings_outcome("settings-sharing", *quirks)
                self.assertIs(result["passed"], True, result)
                self.assertIn("Online Accounts", result["detail"])
                self.assertIn("app-owned", result["detail"])
                self.assertIn("app-owned", evidence["disposition"])
                self.assertEqual(evidence["shown_panel"], "Online Accounts")
                self.assertEqual(evidence["prerequisites"],
                                 {"file_sharing_schema": False, "rygel_found": False, "rygel_path": None})
                if "settings-a11y-late" in quirks:
                    self.assertIn("sharing", world.a11y_late_served)

    def test_settings_sharing_names_each_breakage(self):
        for quirk, message in (
                ("sharing-schema", "org.gnome.desktop.file-sharing"),
                ("sharing-rygel", "command -v rygel succeeded"),
                ("sharing-panel", "Sharing panel or Sharing sidebar row"),
                ("sharing-sidebar-row", "Sharing panel or Sharing sidebar row"),
                ("sharing-controls", "Settings showed Sharing controls"),
                ("sharing-no-toplevel", "Settings showed no panel frame")):
            with self.subTest(quirk):
                _, result, evidence, dumps = self.settings_outcome("settings-sharing", quirk)
                self.assertIs(result["passed"], False)
                self.assertIn(message, result["detail"])
                self.assertIn(message, evidence["failure"])
                self.assertIn("settings-sharing-tree.json", dumps)

    def test_settings_online_accounts_asserts_panel_and_zero_accounts(self):
        self.assertIn("V-SETTINGS-ONLINE-ACCOUNTS", shell.GATES)
        self.assertNotIn("V-SETTINGS-ONLINE-ACCOUNTS", shell.REPORT_ONLY_GATES)
        for quirks, offline, owned in (
                ((), True, False),
                (("settings-a11y-late",), True, False),
                (("goa-late-content",), True, False),
                (("goa-late-sidebar-first",), True, False),
                (("goa-owned-empty",), True, True),
                (("goa-online",), False, False)):
            with self.subTest(quirks):
                world, result, evidence, _ = self.settings_outcome("settings-online-accounts", *quirks)
                self.assertIs(result["passed"], True, result)
                self.assertIn("online-accounts", result["detail"])
                self.assertIn("Connect an Account", result["detail"])
                self.assertIn("app-owned", result["detail"])
                self.assertIn("app-owned", evidence["disposition"])
                self.assertEqual(evidence["toplevels"], ["Settings"])
                self.assertIs(evidence["offline_banner"], offline)
                self.assertIs(evidence["goa_bus"]["owned"], owned)
                if "settings-a11y-late" in quirks:
                    self.assertIn("online-accounts", world.a11y_late_served)
                if "goa-late-content" in quirks or "goa-late-sidebar-first" in quirks:
                    self.assertGreaterEqual(world.goa_reads, 4)

    def test_settings_online_accounts_names_each_breakage(self):
        for quirk, message in (
                (("goa-wrong-panel",), "lacked 'Connect an Account'"),
                (("goa-no-toplevel",), "Settings showed no panel frame"),
                (("goa-no-connect",), "lacked 'Connect an Account'"),
                (("goa-your-accounts",), "showed 'Your Accounts'"),
                (("goa-late-content", "goa-your-accounts"), "showed 'Your Accounts'"),
                (("goa-never-settles",), "Settings never showed a settled Online Accounts panel"),
                (("goa-account-present",), "org.gnome.OnlineAccounts has configured account object(s)"),
                (("goa-bus-error",), "org.gnome.OnlineAccounts GetManagedObjects failed"),
                (("goa-truncated",), "exceeded the 64-object bound"),
                (("goa-missing-bus",), "the session bus reading for org.gnome.OnlineAccounts is missing or malformed")):
            with self.subTest(quirk):
                _, result, evidence, dumps = self.settings_outcome("settings-online-accounts", *quirk)
                self.assertIs(result["passed"], False)
                self.assertIn(message, result["detail"])
                self.assertIn(message, evidence["failure"])
                self.assertIn("settings-online-accounts-tree.json", dumps)

    def test_settings_bluetooth_turns_the_emulated_adapter_off_and_on(self):
        self.assertIn("V-SETTINGS-BLUETOOTH", shell.REPORT_ONLY_GATES)
        self.assertNotIn("V-SETTINGS-BLUETOOTH", shell.GATES)
        for quirks in ((), ("settings-a11y-late",), ("bt-late-content",), ("bt-late-sidebar-first",)):
            with self.subTest(quirks):
                world, result, evidence, _ = self.settings_outcome("settings-bluetooth", *quirks)
                self.assertIs(result["passed"], True, result)
                self.assertIn("emulated", result["detail"])
                self.assertIn("physical radio", evidence["disposition"])
                self.assertEqual(world.bt_clicks, 2)
                self.assertEqual(evidence["off"]["adapters"], {"/org/bluez/hci0": False})
                self.assertIs(evidence["off"]["rfkill"][0]["soft"], True)
                self.assertEqual(evidence["on"]["adapters"], {"/org/bluez/hci0": True})
                self.assertIn("switch 'Enable' checked", evidence["tree"]["open"])
                self.assertIn("switch 'Enable' unchecked", evidence["tree"]["off"])
                self.assertIs(world.bt_adapter, False, "no later gate sees an adapter")
                if "bt-late-content" in quirks:
                    self.assertGreaterEqual(world.bt_reads, 4)

    def test_settings_bluetooth_names_each_breakage_and_cleans_up(self):
        for quirk, message in (
                ("bt-no-vhci", "no /dev/vhci"),
                ("bt-no-adapter", "no hci adapter appeared"),
                ("bt-switch-renamed", "never showed the adapter's switch"),
                ("bt-switch-dead", "Powered stayed [True]"),
                ("bt-powered-stuck", "Powered stayed [True]"),
                ("bt-rfkill-open", "rfkill"),
                ("bt-no-tile", "showed no Bluetooth tile"),
                ("bt-shell-stale", "Bluetooth tile did not turn off"),
                ("bt-only-rfkill", "'Airplane Mode is On'"),
                ("bt-not-released", "adapter was not removed"),
                ("bt-cleanup-error", "modprobe -r mac80211_hwsim exited 1")):
            with self.subTest(quirk):
                world, result, evidence, dumps = self.settings_outcome("settings-bluetooth", quirk)
                self.assertIs(result["passed"], False)
                self.assertIn(message, result["detail"])
                if quirk not in ("bt-not-released", "bt-cleanup-error"):
                    self.assertIn(message, evidence["failure"])
                    self.assertIn("settings-bluetooth-tree.json", dumps)
                self.assertEqual(world.bt_releases, 1)
                self.assertIs(world.bt_adapter, False)
                if quirk in ("bt-no-vhci", "bt-no-adapter"):
                    self.assertEqual(evidence["start"]["diagnostics"]["kernel"], ["hci"])
                    self.assertEqual(world.bt_clicks, 0)
                if quirk == "bt-only-rfkill":
                    self.assertEqual(world.bt_clicks, 1, "the dead switch is not clicked")
                if quirk == "bt-switch-renamed":
                    self.assertIn("switch 'Power' checked", evidence["tree"]["open"])

    def test_settings_bluetooth_keeps_the_first_failure_when_cleanup_fails_too(self):
        _, result, _, _ = self.settings_outcome("settings-bluetooth", "bt-switch-dead", "bt-cleanup-error")
        self.assertIn("Powered stayed [True]", result["detail"])
        self.assertIn("modprobe -r mac80211_hwsim exited 1", result["detail"])

    def test_settled_settings_tree_requires_predicate_and_two_matching_reads(self):
        gate = shell.ShellGates(mock.Mock(), mock.Mock(), ".", lambda *_a, **_k: None, lambda *_a: b"")
        reads = [
            [{"name": "Loading"}],
            [{"name": "About"}],
            [{"name": "About"}, {"name": "Extra"}],
            [{"name": "About"}, {"name": "Extra"}],
        ]
        clock = [0.0]

        def advance(seconds):
            clock[0] += seconds

        with mock.patch.object(gate, "settings_tree", side_effect=lambda: reads.pop(0)), \
                mock.patch.object(shell.time, "monotonic", side_effect=lambda: clock[0]), \
                mock.patch.object(shell.time, "sleep", side_effect=advance):
            self.assertEqual(
                gate.settled_settings_tree(lambda n: shell.has(n, "About"), "never settled", timeout=10),
                [{"name": "About"}, {"name": "Extra"}],
            )
        self.assertEqual(reads, [])

        with mock.patch.object(gate, "settings_tree", return_value=[{"name": "Loading"}]), \
                mock.patch.object(shell.time, "monotonic", side_effect=lambda: clock[0]), \
                mock.patch.object(shell.time, "sleep", side_effect=advance):
            with self.assertRaisesRegex(shell.GateError, "never settled"):
                gate.settled_settings_tree(lambda n: shell.has(n, "About"), "never settled", timeout=1)

    def test_every_report_only_verdict_is_kept_for_the_end_of_the_lane(self):
        shell.VERDICTS.clear()
        self.addCleanup(shell.VERDICTS.clear)
        self.assertEqual(shell.report_only_verdicts(), [("V-SETTINGS-BLUETOOTH", False, "not reached")])
        for quirks, expected in ((set(), True), ({"bt-no-adapter"}, False)):
            with self.subTest(quirks=quirks):
                shell.VERDICTS.clear()
                run_world(quirks)
                (gate, passed, detail), = shell.report_only_verdicts()
                self.assertEqual((gate, passed), ("V-SETTINGS-BLUETOOTH", expected))
        self.assertIn("no hci adapter", detail)

    def test_the_restart_half_never_raises(self):
        with tempfile.TemporaryDirectory() as out:
            record = mock.Mock()
            self.assertFalse(shell.run_sound_profile_restart(mock.Mock(), mock.Mock(), out, record))
        name, passed, detail = record.call_args.args
        self.assertEqual((name, passed), ("V-SOUND-PROFILE-RESTART", False))
        self.assertIn("not run", detail)

    def test_the_restart_half_records_when_its_result_file_cannot_be_written(self):
        write_text = Path.write_text

        def refuse(path, *args, **kwargs):
            if path.name == "sound-profile-restart-result.json":
                raise OSError("disk full")
            return write_text(path, *args, **kwargs)

        with tempfile.TemporaryDirectory() as out, mock.patch.object(Path, "write_text", refuse):
            record = mock.Mock()
            self.assertFalse(shell.run_sound_profile_restart(mock.Mock(), mock.Mock(), out, record))
        name, passed, detail = record.call_args.args
        self.assertEqual((name, passed), ("V-SOUND-PROFILE-RESTART", False))
        self.assertIn("result file not written: disk full", detail)

    def test_a_module_silent_on_wayland_runs_both_cases_through_xwayland(self):
        records, world, _ = run_world({"sound-silent-on-wayland"})
        self.assertEqual(world.sound_plays, [("present", "wayland"), ("present", "x11"), ("absent", "x11")])
        passed, detail = records["V-SOUND-FEEDBACK"]
        self.assertIs(passed, True, detail)
        self.assertIn("x11", detail)

    def test_a_failed_fixture_start_fails_every_gate_and_still_cleans_up(self):
        world, clock, records = World(), Clock(), {}
        agent = FakeAgent(world)
        original = agent.run

        def failing(action, *args, timeout=30):
            if action == "gates-start":
                return {"gates_error": "RuntimeError: no map"}
            return original(action, *args, timeout=timeout)
        agent.run = failing
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                mock.patch("time.monotonic", clock.monotonic):
            shell.run(FakeQmp(world), agent, out, lambda n, ok, d: records.__setitem__(n, (ok, d)), None)
        self.assertEqual(set(records), set(shell.GATES) - {shell.RESTART_GATE})
        self.assertTrue(all(not ok and "no map" in detail for ok, detail in records.values()))
        self.assertEqual([a for a, _ in agent.calls][-2:], ["gates-banners", "gates-stop"])

    def test_unconfirmed_cleanup_raises_after_recording(self):
        world, clock, records = World(), Clock(), {}
        agent = FakeAgent(world)
        original = agent.run
        agent.run = lambda action, *args, timeout=30: ({"gates_error": "RuntimeError: windows remain"}
                                                      if action in ("gates-start", "gates-stop")
                                                      else original(action, *args, timeout=timeout))
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                mock.patch("time.monotonic", clock.monotonic), self.assertRaises(RuntimeError) as raised:
            shell.run(FakeQmp(world), agent, out, lambda n, ok, d: records.__setitem__(n, (ok, d)), None)
        self.assertIn("windows remain", str(raised.exception))
        self.assertEqual(set(records), set(shell.GATES) - {shell.RESTART_GATE})


# ---- the guest probe's new actions -------------------------------------------

def guest_constant(name):
    """A module-level literal of the guest probe."""
    tree = ast.parse((ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text())
    return next(ast.literal_eval(node.value) for node in tree.body
                if isinstance(node, ast.Assign) and getattr(node.targets[0], "id", None) == name)


def guest_scope(*names, **extra):
    source = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates"
    tree = ast.parse(source.read_text())
    body = [node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name in names]
    scope = {"json": json, "re": __import__("re"), "time": __import__("time"),
             "SCENE_KEYS": ("layers",), **extra}
    exec(compile(ast.Module(body=body, type_ignores=[]), str(source), "exec"), scope)
    return scope


class PrintersGuest(unittest.TestCase):
    """The guest's printers action itself, with its commands stubbed."""

    def test_release_removes_only_the_loopback_queue_and_stops_the_server(self):
        source = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates"
        loader = importlib.machinery.SourceFileLoader("tuna_vm_guest_printers", str(source))
        guest = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        with mock.patch("pwd.getpwnam"):  # the image's tuna-test account
            loader.exec_module(guest)
        queues = {"office": "ipp://printer.example/ipp/print"}
        ran = []

        def command(argv, **_kwargs):
            ran.append(argv)
            if argv[0] == "lpadmin":
                del queues[argv[2]]
            listed = "".join(f"device for {name}: {uri}\n" for name, uri in queues.items())
            return mock.Mock(stdout=listed)

        with tempfile.TemporaryDirectory() as directory, \
                mock.patch.object(guest.pathlib, "Path", lambda path: Path(directory, Path(path).name)), \
                mock.patch.object(guest.subprocess, "run", command), \
                mock.patch.object(guest.subprocess, "Popen") as server, \
                mock.patch("socket.create_connection"), \
                mock.patch.object(guest, "close_unit_settings"), \
                mock.patch.object(guest, "fake_cups_pids", lambda _key: [42]), \
                mock.patch.object(guest, "terminate") as terminate:
            self.assertEqual(guest.printers("start", "k")["address"], FAKE_ADDRESS)
            self.assertIn("--fake-cups", server.call_args.args[0])
            self.assertEqual(guest.printers("queue", "k"), {"queues": {}})
            queues[FAKE_QUEUE] = f"ipp://{FAKE_ADDRESS}/printers/{FAKE_QUEUE}"
            self.assertEqual(list(guest.printers("queue", "k")["queues"]), [FAKE_QUEUE])
            self.assertEqual(guest.printers("release", "k"), {"released": True, "queues_left": []})
        self.assertEqual(list(queues), ["office"])
        self.assertIn(["lpadmin", "-x", FAKE_QUEUE], ran)
        terminate.assert_called_once_with([42], "loopback print server")


class UpdatesAndSharingGuest(unittest.TestCase):
    """The guest's gates-updates, gates-sharing and --bus-services actions."""

    def test_guest_constants_match_host_harness(self):
        self.assertEqual(guest_constant("UPDATES_SERVICES"), shell.UPDATES_SERVICES)
        self.assertEqual(guest_constant("FILE_SHARING_SCHEMA"), shell.FILE_SHARING_SCHEMA)

    def test_bus_services_covers_unowned_owned_and_failed_pid_lookups_on_both_buses(self):
        class FakeGError(Exception):
            pass

        class FakeVariant:
            def __init__(self, sig, value):
                self.sig = sig
                self.value = value

            def unpack(self):
                return self.value

        calls = []

        class FakeBus:
            def __init__(self, label, listed, pids, activatable):
                self.label = label
                self.listed = listed
                self.pids = pids
                self.activatable = activatable

            def call_sync(self, dest, path, iface, method, variant, reply_type, flags, timeout, cancellable):
                calls.append((self.label, dest, path, iface, method,
                              (variant.sig, variant.value) if variant is not None else None,
                              reply_type, flags, timeout, cancellable))
                if method == "ListNames":
                    return FakeVariant("(as)", (self.listed,))
                if method == "ListActivatableNames":
                    return FakeVariant("(as)", (self.activatable,))
                if method == "GetConnectionUnixProcessID":
                    assert variant is not None and variant.sig == "(s)"
                    name, = variant.value
                    outcome = self.pids[name]
                    if isinstance(outcome, Exception):
                        raise outcome
                    return FakeVariant("(u)", (outcome,))
                raise AssertionError(method)

        with tempfile.TemporaryDirectory() as tmp:
            proc = Path(tmp, "proc")
            (proc / "1234").mkdir(parents=True)
            (proc / "1234" / "comm").write_text("gnome-software\n")
            # pid 5678 intentionally has no /proc/5678/comm to exercise the OSError fallback.

            def fake_path(raw):
                prefix = "/proc/"
                if isinstance(raw, str) and raw.startswith(prefix):
                    return proc / raw.removeprefix(prefix)
                return Path(raw)

            session_bus = FakeBus(
                "session",
                listed=["org.gnome.Software", "org.freedesktop.Notifications"],
                pids={"org.gnome.Software": 1234},
                activatable=["org.gnome.Software", "org.freedesktop.Notifications"],
            )
            system_bus = FakeBus(
                "system",
                listed=["org.freedesktop.PackageKit", "org.gnome.Software"],
                pids={"org.freedesktop.PackageKit": FakeGError("NameHasNoOwner"),
                      "org.gnome.Software": 5678},
                activatable=["org.freedesktop.PackageKit", "org.freedesktop.Accounts"],
            )
            fake_gio = types.SimpleNamespace(
                BusType=types.SimpleNamespace(SESSION=1, SYSTEM=2),
                DBusCallFlags=types.SimpleNamespace(NONE=0),
                bus_get_sync=lambda kind, cancellable: (
                    session_bus if (kind, cancellable) == (1, None)
                    else system_bus if (kind, cancellable) == (2, None)
                    else None
                ),
            )
            fake_glib = types.SimpleNamespace(Error=FakeGError, Variant=FakeVariant)
            repository = types.SimpleNamespace(Gio=fake_gio, GLib=fake_glib)
            gi_mod = types.SimpleNamespace(repository=repository)

            scope = guest_scope(
                "bus_services",
                UPDATES_SERVICES=guest_constant("UPDATES_SERVICES"),
                pathlib=types.SimpleNamespace(Path=fake_path),
            )
            with mock.patch.dict(sys.modules, {"gi": gi_mod, "gi.repository": repository}):
                got = scope["bus_services"]()

        self.assertEqual(got, {
            "session": {
                "owners": {
                    "org.freedesktop.PackageKit": None,
                    "org.gnome.Software": {"pid": 1234, "comm": "gnome-software"},
                },
                "activatable": ["org.freedesktop.Notifications", "org.gnome.Software"],
            },
            "system": {
                "owners": {
                    "org.freedesktop.PackageKit": {"pid": None},
                    "org.gnome.Software": {"pid": None},
                },
                "activatable": ["org.freedesktop.Accounts", "org.freedesktop.PackageKit"],
            },
        })
        # Never queries GetConnectionUnixProcessID for a name absent from ListNames.
        self.assertNotIn(
            ("session", "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
             "GetConnectionUnixProcessID", ("(s)", ("org.freedesktop.PackageKit",)), None, 0, 5000, None),
            calls,
        )
        self.assertTrue(all(
            dest == "org.freedesktop.DBus" and path == "/org/freedesktop/DBus"
            and iface == "org.freedesktop.DBus" and flags == 0 and timeout == 5000
            for _, dest, path, iface, _, _, _, flags, timeout, _ in calls
        ))

    def test_updates_opens_system_reads_bus_services_and_closes(self):
        calls, closed = [], []
        scope = guest_scope(
            "updates", call_user=lambda *cmd, timeout=15: calls.append(cmd) or '{"session": {}, "system": {}}',
            start_unit_settings=lambda key, *panel: calls.append((key, panel)) or {"pid": 900},
            close_unit_settings=lambda key: closed.append(key),
            SELF="/probe", sys=sys,
        )
        self.assertEqual(scope["updates"]("settings", "k"), {"pid": 900})
        self.assertEqual(calls[-1], ("k", ("system",)))
        self.assertEqual(scope["updates"]("read", "k"), {"session": {}, "system": {}})
        self.assertEqual(calls[-1], (sys.executable, "/probe", "--bus-services"))
        self.assertEqual(scope["updates"]("release", "k"), {"released": True})
        self.assertEqual(closed, ["k"])
        with self.assertRaises(ValueError):
            scope["updates"]("other", "k")

    def test_sharing_checks_schemas_and_rygel_opens_sharing_and_closes(self):
        calls, closed = [], []
        rygel_rc = [1, 0]
        rygel_out = ["", "/usr/bin/rygel\n"]
        schemas = ["org.gnome.desktop.interface\n", "org.gnome.desktop.file-sharing\n"]

        def run_cmd(argv, **_kwargs):
            calls.append(argv)
            return mock.Mock(returncode=rygel_rc.pop(0), stdout=rygel_out.pop(0))

        scope = guest_scope(
            "sharing", "sharing_prereqs",
            FILE_SHARING_SCHEMA="org.gnome.desktop.file-sharing",
            OWNER=mock.Mock(pw_name="tuna-test"),
            session_env=lambda: ["WAYLAND_DISPLAY=wayland-1"],
            call_user=lambda *cmd, timeout=15: schemas.pop(0),
            subprocess=mock.Mock(run=run_cmd),
            start_unit_settings=lambda key, *panel: calls.append((key, panel)) or {"pid": 900},
            close_unit_settings=lambda key: closed.append(key),
        )
        self.assertEqual(scope["sharing"]("read", "k"),
                         {"file_sharing_schema": False, "rygel_found": False, "rygel_path": None})
        self.assertEqual(scope["sharing"]("read", "k"),
                         {"file_sharing_schema": True, "rygel_found": True, "rygel_path": "/usr/bin/rygel"})
        self.assertEqual(scope["sharing"]("settings", "k"), {"pid": 900})
        self.assertEqual(calls[-1], ("k", ("sharing",)))
        self.assertEqual(scope["sharing"]("release", "k"), {"released": True})
        self.assertEqual(closed, ["k"])
        with self.assertRaises(ValueError):
            scope["sharing"]("other", "k")


class OnlineAccountsAndBluetoothGuest(unittest.TestCase):
    """The guest's gates-online-accounts and --managed-objects actions."""

    def test_guest_constants_match_host_harness(self):
        self.assertEqual(guest_constant("GOA_SERVICE"), shell.GOA_SERVICE)
        self.assertEqual(guest_constant("GOA_PATH"), shell.GOA_PATH)
        self.assertEqual(guest_constant("BLUEZ_SERVICE"), shell.BLUEZ_SERVICE)
        self.assertEqual(guest_constant("BLUEZ_PATH"), shell.BLUEZ_PATH)
        self.assertEqual(guest_constant("MANAGED_OBJECT_TARGETS"), {
            "online-accounts": ("session", shell.GOA_SERVICE, shell.GOA_PATH),
            "bluetooth": ("system", shell.BLUEZ_SERVICE, shell.BLUEZ_PATH),
        })

    def _fake_gi(self, session_bus, system_bus):
        class FakeGError(Exception):
            pass

        class FakeVariant:
            def __init__(self, sig, value):
                self.sig = sig
                self.value = value

            def unpack(self):
                return self.value

        fake_gio = types.SimpleNamespace(
            BusType=types.SimpleNamespace(SESSION=1, SYSTEM=2),
            DBusCallFlags=types.SimpleNamespace(NONE=0, NO_AUTO_START=1),
            bus_get_sync=lambda kind, cancellable: (
                session_bus if (kind, cancellable) == (1, None)
                else system_bus if (kind, cancellable) == (2, None)
                else None
            ),
        )
        fake_glib = types.SimpleNamespace(
            Error=FakeGError, Variant=FakeVariant, VariantType=lambda sig: sig
        )
        repository = types.SimpleNamespace(Gio=fake_gio, GLib=fake_glib)
        return types.SimpleNamespace(repository=repository), repository, FakeGError, FakeVariant

    def test_managed_objects_returns_unowned_empty_without_activating(self):
        calls = []

        class FakeBus:
            def call_sync(self, dest, path, iface, method, variant, reply_type, flags, timeout, cancellable):
                calls.append((dest, path, iface, method, flags))
                if method == "ListNames":
                    return FakeVariant("(as)", (["org.freedesktop.Notifications"],))
                if method == "ListActivatableNames":
                    return FakeVariant("(as)", (["org.gnome.OnlineAccounts", "org.bluez"],))
                raise AssertionError(f"unexpected call {dest} {method}")

        FakeBusObj = FakeBus()
        gi_mod, repository, _, FakeVariant = self._fake_gi(FakeBusObj, FakeBusObj)
        scope = guest_scope(
            "managed_objects",
            MANAGED_OBJECT_TARGETS=guest_constant("MANAGED_OBJECT_TARGETS"),
            MANAGED_OBJECT_LIMIT=guest_constant("MANAGED_OBJECT_LIMIT"),
        )
        with mock.patch.dict(sys.modules, {"gi": gi_mod, "gi.repository": repository}):
            goa = scope["managed_objects"]("online-accounts")
            bt = scope["managed_objects"]("bluetooth")
        self.assertEqual(goa, {
            "bus": "session", "service": "org.gnome.OnlineAccounts", "path": "/org/gnome/OnlineAccounts",
            "owned": False, "owner": None, "activatable": True, "objects": {}, "object_count": 0, "truncated": False,
        })
        self.assertEqual(bt, {
            "bus": "system", "service": "org.bluez", "path": "/",
            "owned": False, "owner": None, "activatable": True, "objects": {}, "object_count": 0, "truncated": False,
        })
        self.assertFalse(any(method in ("GetConnectionUnixProcessID", "GetManagedObjects")
                             for _, _, _, method, _ in calls))

    def test_managed_objects_reads_goa_and_bluez_safely_when_owned(self):
        calls = []

        class FakeBus:
            def __init__(self, listed, pids, managed):
                self.listed = listed
                self.pids = pids
                self.managed = managed

            def call_sync(self, dest, path, iface, method, variant, reply_type, flags, timeout, cancellable):
                calls.append((dest, path, iface, method, reply_type, flags))
                if method == "ListNames":
                    return FakeVariant("(as)", (self.listed,))
                if method == "ListActivatableNames":
                    return FakeVariant("(as)", (self.listed,))
                if method == "GetConnectionUnixProcessID":
                    name, = variant.value
                    outcome = self.pids[name]
                    if isinstance(outcome, Exception):
                        raise outcome
                    return FakeVariant("(u)", (outcome,))
                if method == "GetManagedObjects":
                    if isinstance(self.managed, Exception):
                        raise self.managed
                    return FakeVariant("(a{oa{sa{sv}}})", (self.managed,))
                raise AssertionError(method)

        with tempfile.TemporaryDirectory() as tmp:
            proc = Path(tmp, "proc")
            (proc / "930").mkdir(parents=True)
            (proc / "930" / "comm").write_text("goa-daemon\n")
            # pid 940 intentionally has no /proc/940/comm to test OSError fallback.

            def fake_path(raw):
                prefix = "/proc/"
                if isinstance(raw, str) and raw.startswith(prefix):
                    return proc / raw.removeprefix(prefix)
                return Path(raw)

            session_bus = FakeBus(
                listed=["org.gnome.OnlineAccounts"],
                pids={"org.gnome.OnlineAccounts": 930},
                managed={
                    "/org/gnome/OnlineAccounts/Manager": {"org.gnome.OnlineAccounts.Manager": {"Secret": b"x"}},
                    "/org/gnome/OnlineAccounts/Accounts/a1": {"org.gnome.OnlineAccounts.Account": {"Identity": "u"}},
                },
            )
            system_bus = FakeBus(
                listed=["org.bluez"],
                pids={"org.bluez": 940},
                managed={f"/obj/{i:02d}": {"org.bluez.Device1": {}} for i in range(65)},
            )
            gi_mod, repository, FakeGError, FakeVariant = self._fake_gi(session_bus, system_bus)
            scope = guest_scope(
                "managed_objects",
                MANAGED_OBJECT_TARGETS=guest_constant("MANAGED_OBJECT_TARGETS"),
                MANAGED_OBJECT_LIMIT=guest_constant("MANAGED_OBJECT_LIMIT"),
                pathlib=types.SimpleNamespace(Path=fake_path),
            )
            with mock.patch.dict(sys.modules, {"gi": gi_mod, "gi.repository": repository}):
                goa = scope["managed_objects"]("online-accounts")
                bt = scope["managed_objects"]("bluetooth")
                system_bus.managed = FakeGError("AccessDenied")
                bt_err = scope["managed_objects"]("bluetooth")

        self.assertEqual(goa, {
            "bus": "session", "service": "org.gnome.OnlineAccounts", "path": "/org/gnome/OnlineAccounts",
            "owned": True, "owner": {"pid": 930, "comm": "goa-daemon"}, "activatable": True,
            "objects": {
                "/org/gnome/OnlineAccounts/Accounts/a1": ["org.gnome.OnlineAccounts.Account"],
                "/org/gnome/OnlineAccounts/Manager": ["org.gnome.OnlineAccounts.Manager"],
            },
            "object_count": 2, "truncated": False,
        })
        self.assertIs(bt["owned"], True)
        self.assertEqual(bt["owner"], {"pid": None})
        self.assertEqual(bt["object_count"], 65)
        self.assertIs(bt["truncated"], True)
        self.assertEqual(len(bt["objects"]), 64)
        self.assertIn("AccessDenied", bt_err["error"])
        self.assertEqual(bt_err["objects"], {})
        self.assertIn(("org.gnome.OnlineAccounts", "/org/gnome/OnlineAccounts",
                       "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", "(a{oa{sa{sv}}})", 1), calls)
        self.assertIn(("org.bluez", "/", "org.freedesktop.DBus.ObjectManager",
                       "GetManagedObjects", "(a{oa{sa{sv}}})", 1), calls)
        with self.assertRaises(ValueError):
            scope["managed_objects"]("unknown")

    def test_online_accounts_actions_reuse_unit_settings(self):
        calls, closed = [], []
        payload = json.dumps({"bus": "session", "owned": False, "objects": {}})
        scope = guest_scope(
            "panel_disposition", "online_accounts",
            call_user=lambda *cmd, timeout=15: calls.append(cmd) or payload,
            start_unit_settings=lambda key, *panel: calls.append((key, panel)) or {"pid": 900},
            close_unit_settings=lambda key: closed.append(key),
            SELF="/probe", sys=sys,
        )
        self.assertEqual(scope["online_accounts"]("settings", "k"), {"pid": 900})
        self.assertEqual(calls[-1], ("k", ("online-accounts",)))
        self.assertEqual(scope["online_accounts"]("read", "k"), json.loads(payload))
        self.assertEqual(calls[-1], (sys.executable, "/probe", "--managed-objects", "online-accounts"))
        self.assertEqual(scope["online_accounts"]("release", "k"), {"released": True})
        self.assertEqual(closed, ["k"])
        with self.assertRaises(ValueError):
            scope["online_accounts"]("other", "k")


class FakeCups(unittest.TestCase):
    """The guest's loopback print server, as CUPS' client library asks it."""

    def setUp(self):
        import http.client
        import http.server
        scope = guest_scope("fake_cups_server", "ipp_attribute", "ipp_reply", http=http, struct=struct,
                            FAKE_CUPS_PORT=0, FAKE_QUEUE=FAKE_QUEUE, FAKE_PPD=guest_constant("FAKE_PPD"))
        server = scope["fake_cups_server"]()
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.port = server.server_address[1]
        self.connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        self.addCleanup(self.connection.close)

    def ask(self, operation):
        self.connection.request("POST", "/", struct.pack(">BBHI", 2, 0, operation, 7) + b"\x01\x03")
        body = self.connection.getresponse().read()
        self.assertEqual(body[:2] + body[4:8] + body[-1:], struct.pack(">BBIB", 2, 0, 7, 3))
        return struct.unpack(">H", body[2:4])[0], body

    def test_it_lists_one_queue_and_has_no_default(self):
        uri = f"ipp://127.0.0.1:{self.port}/printers/{FAKE_QUEUE}".encode()
        for operation in (0x4002, 0x000B):  # CUPS-Get-Printers, Get-Printer-Attributes
            status, body = self.ask(operation)
            self.assertEqual(status, 0)
            self.assertIn(b"printer-uri-supported" + struct.pack(">H", len(uri)) + uri, body)
            # libcups refuses the whole reply over an enum of 0 ("Bad enum value"), and lists nothing.
            self.assertNotIn(b"printer-type", body)
        status, body = self.ask(0x4001)  # CUPS-Get-Default
        self.assertEqual(status, 0x0406)
        self.assertNotIn(b"printer-name", body)

    def test_it_serves_the_queues_ppd_and_nothing_else(self):
        for path, status in ((f"/printers/{FAKE_QUEUE}.ppd", 200), ("/printers/other.ppd", 404)):
            self.connection.request("GET", path)
            response = self.connection.getresponse()
            body = response.read()
            self.assertEqual(response.status, status)
            self.assertEqual(body.startswith(b"*PPD-Adobe"), status == 200)


class Scripted:
    def __init__(self, snapshots):
        self.snapshots = [json.dumps(s) for s in snapshots]

    def read_text(self):
        return self.snapshots.pop(0) if len(self.snapshots) > 1 else self.snapshots[0]


class Guest(unittest.TestCase):
    def test_the_layer_watch_ends_once_the_popup_has_come_and_gone(self):
        popup = {"namespace": "tuna-workspace-popup", "rect": [540, 340, 200, 120]}
        scope = guest_scope("watch_layer", SCENE=Scripted([{"layers": [BAR]}, {"layers": [BAR]},
                                                           {"layers": [BAR, popup]}, {"layers": [BAR, popup]},
                                                           {"layers": [BAR]}]))
        result = scope["watch_layer"]("tuna-workspace-popup", 3)
        self.assertEqual([s["rect"] for s in result["samples"]], [popup["rect"]])
        self.assertTrue(result["gone"])
        with self.assertRaises(ValueError):
            scope["watch_layer"]("../../etc", 3)

    def test_scene_keys_carry_what_the_shell_gates_read(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        keys = ast.literal_eval(next(node.value for node in ast.parse(source).body
                                     if isinstance(node, ast.Assign)
                                     and getattr(node.targets[0], "id", None) == "SCENE_KEYS"))
        # animation_slowdown included: V-MINIMIZE-ANIMATION's 400 ms times the factor needs it too.
        for key in ("animation_slowdown", "previews", "thumbnails", "workspace_cards", "workspaces",
                    "active_workspace", "tile_preview", "workspace_slide", "session_mode", "overview_state",
                    "overview_app_grid", "overview_progress", "pointer_position", "layers"):
            self.assertIn(key, keys)
        self.assertEqual(set(World().scene()) - set(keys), set())

    def test_notification_text_is_fixed_vocabulary(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        text = ast.literal_eval(next(node.value.args[0] for node in ast.parse(source).body
                                     if isinstance(node, ast.Assign) and getattr(node.targets[0], "id", None) == "TEXT"))
        import re
        self.assertTrue(re.fullmatch(text, "Tuna VM Gates first banner 0123abcd"))
        self.assertIsNone(re.fullmatch(text, "-u critical"))
        self.assertIsNone(re.fullmatch(text, "x" * 80))

    def test_the_region_release_resets_an_unset_format_and_sets_a_chosen_one(self):
        for saved_region, call in (("", ("reset", "org.gnome.system.locale", "region")),
                                   ("fr_FR.UTF-8", ("set", "org.gnome.system.locale", "region", "fr_FR.UTF-8"))):
            with self.subTest(saved_region), tempfile.TemporaryDirectory() as directory:
                saved, calls = Path(directory, "saved.json"), []
                saved.write_text(json.dumps({"region": saved_region, "formats_locale": None}))
                scope = guest_scope("region", region_saved=lambda _key: saved, nm_system_bus=lambda: None,
                                    close_unit_settings=lambda _key: None,
                                    call_user=lambda *argv: calls.append(argv),
                                    region_reading=lambda _bus: {"region": saved_region, "formats_locale": None})
                self.assertEqual(scope["region"]("release", "k")["restored"]["region"], saved_region)
                self.assertEqual(calls, [("gsettings", *call)])
                self.assertFalse(saved.exists())

    def test_every_shell_gate_is_defaulted_by_the_lane(self):
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        self.assertIn("for gate in SHELL_GATES:", lane)
        self.assertIn('on_tablet("shell-gates"', lane)
        self.assertIn("results.setdefault(PANEL_LAYOUT_GATE", lane)
        self.assertIn("run_panel_layout(", lane)

    def test_gates_scale_allows_only_expected_values(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-scale"', source)
        self.assertIn('SCALE_VALUES = ("1.0", "1.25")', source)
        scope = guest_scope("scale", SCALE_VALUES=("1.0", "1.25"), sys=sys,
                            SELF="/usr/libexec/tuna-vm-desktop-gates",
                            call_user=lambda *argv: json.dumps({"ok": list(argv[2:])}))
        self.assertEqual(scope["scale"]("get"), {"ok": ["--display-scale", "get"]})
        self.assertEqual(scope["scale"]("set", "1.25"), {"ok": ["--display-scale", "set", "1.25"]})
        for bad in (("set", "2.0"), ("set", "1.5"), ("get", "1.0"), ("bogus",)):
            with self.subTest(bad), self.assertRaises(ValueError):
                scope["scale"](*bad)


def guest_constant(name):
    source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
    return ast.literal_eval(next(node.value for node in ast.parse(source).body if isinstance(node, ast.Assign)
                                 and getattr(node.targets[0], "id", None) == name))


class FakeClickpad:
    """The emulator's Touchpad and a compositor that follows it at once."""
    NAME = "Synaptics TM3053-004"
    OVERVIEW_MM, WORKSPACE_MM = 30.0, 40.0

    def __init__(self, breaks=None):
        self.breaks, self.plugged, self.closed, self.calls = breaks, False, 0, []
        self.travel, self.axis, self.down_now = 0.0, None, False
        self.base, self.workspace, self.release, self.history = 0.0, 0, None, []

    def Touchpad(self):  # noqa: N802 - the emulator module's class
        self.plugged = True
        return self

    def down(self, count):
        self.calls.append(("down", count))
        self.down_now, self.travel, self.axis = True, 0.0, None

    def hold(self, ms):
        self.calls.append(("hold", ms))

    def move(self, dx, dy, ms):
        self.calls.append(("move", dx, dy, ms))
        if self.breaks == "move":
            raise ValueError("fingers ran off the pad")
        self.axis = "horizontal" if dx else "vertical"
        self.travel += dx or dy

    def progress(self):
        moved = -self.travel / self.OVERVIEW_MM if self.axis == "vertical" else 0.0
        return max(0.0, min(1.0, self.base + moved))

    def up(self):
        self.calls.append(("up",))
        if self.axis == "vertical":
            start = self.progress()
            self.base = float(round(start))
            self.release = {"from": start, "target": self.base, "velocity": 0.0}
        elif abs(self.travel) > self.WORKSPACE_MM / 2:
            target = self.workspace + (1 if self.travel < 0 else -1)
            self.history.append({"from": self.workspace, "to": target, "gesture": True})
            self.workspace = target
        self.down_now, self.travel, self.axis = False, 0.0, None

    def close(self):
        self.closed += 1
        self.plugged = self.breaks == "stays"

    def read_text(self):
        devices = [{"name": "QEMU HID Tablet", "kind": "pointer"}]
        if self.plugged and self.breaks != "unlisted":
            devices.append({"name": self.NAME, "kind": "touchpad", "natural_scroll": True})
        progress = self.progress()
        return json.dumps({
            "input_devices": devices, "overview_progress": progress,
            "overview_open": self.base == 1 and not self.down_now, "active_workspace": self.workspace,
            "touchpad_swipe": {"active": self.axis is not None, "fingers": 3 if self.axis else None,
                               "orientation": self.axis},
            "overview_motion": {"release": self.release, "open": {"samples": [0.0] * 1000}},
            "workspace_slide": {"in_flight": None, "history": self.history}})


class TouchpadGuest(unittest.TestCase):
    def probe(self, pad):
        clock = Clock()
        scope = guest_scope("touchpad", "touchpad_state", "touchpad_sample", "touchpad_until", SCENE=pad, time=clock,
                            TOUCHPAD_STEPS=guest_constant("TOUCHPAD_STEPS"), touchpad_emulator=lambda: pad)
        return scope["touchpad"]

    def test_the_steps_drive_the_emulator_into_records_the_host_accepts(self):
        pad = FakeClickpad()
        probe = self.probe(pad)
        records = {step: probe(step) for step in shell.TOUCHPAD_STEPS}
        self.assertEqual(shell.touchpad_problems(records, 0), [])
        self.assertEqual(tuple(guest_constant("TOUCHPAD_STEPS")), shell.TOUCHPAD_STEPS)
        self.assertEqual(pad.closed, len(shell.TOUCHPAD_STEPS), "each call removes its own clickpad")
        self.assertEqual({call[1] for call in pad.calls if call[0] == "down"}, {3})
        self.assertLess(len(json.dumps(records)), 8192, "the record is bounded")

    def test_only_the_fixed_steps_run(self):
        pad = FakeClickpad()
        for bad in ("down 3", "swipe", "", "../overview-open"):
            with self.subTest(bad), self.assertRaises(ValueError):
                self.probe(pad)(bad)
        self.assertFalse(pad.plugged)

    def test_the_clickpad_is_removed_whatever_fails(self):
        for breaks, error in (("move", ValueError), ("unlisted", RuntimeError)):
            with self.subTest(breaks):
                pad = FakeClickpad(breaks)
                with self.assertRaises(error):
                    self.probe(pad)("overview-open")
                self.assertEqual((pad.closed, pad.plugged), (1, False))

    def test_a_clickpad_the_compositor_keeps_is_reported(self):
        self.assertIs(self.probe(FakeClickpad("stays"))("overview-open")["device_gone"], False)

    def test_a_kernel_without_uinput_fails_with_its_name(self):
        ran = []

        def modprobe(argv, **_):
            ran.append(argv)
            return subprocess.CompletedProcess(argv, 1, "", "modprobe: FATAL: Module uinput not found.")
        with tempfile.TemporaryDirectory() as scratch:
            scope = guest_scope("touchpad_emulator", UINPUT=Path(scratch, "uinput"), importlib=importlib,
                                TOUCHPAD_EMULATOR="/nonexistent",
                                subprocess=mock.Mock(run=modprobe))
            with self.assertRaisesRegex(RuntimeError, "the guest kernel has no uinput module.*uinput not found"):
                scope["touchpad_emulator"]()
        self.assertEqual(ran, [["modprobe", "uinput"]])

    def test_both_images_install_the_emulator_and_evdev_in_the_fixture_layer_only(self):
        lane = ROOT / "packaging" / "marlin" / "vm-lane"
        target = guest_constant("TOUCHPAD_EMULATOR")
        for name, install in (("Containerfile", "pacman -Syu --needed --noconfirm qemu-guest-agent"),
                              ("Containerfile.published", "/run/tuna-vm-published-pacman qemu-guest-agent")):
            with self.subTest(name):
                text = (lane / name).read_text()
                self.assertIn(f"COPY scripts/lib/tuna-uinput-touchpad.py {target}\n", text)
                self.assertIn("python-evdev", text.split(install, 1)[1].split("&&", 1)[0].split())
        self.assertNotIn("evdev", (ROOT / "packaging" / "marlin" / "Containerfile").read_text())


class SoundGuest(unittest.TestCase):
    """The pure parts of the guest's gates-sound action."""
    @staticmethod
    def node(ident, name, media, state="running", **props):
        return {"id": ident, "type": "PipeWire:Interface:Node", "info": {
            "state": state, "props": {"node.name": name, "media.class": media, **props},
            "params": {"Props": [{"channelVolumes": [0.064, 0.064], "mute": False}]}}}

    @staticmethod
    def default(name):
        return {"id": 30, "type": "PipeWire:Interface:Metadata", "props": {"metadata.name": "default"},
                "metadata": [{"subject": 0, "key": "default.audio.sink", "value": {"name": name}}]}

    def test_the_default_sink_is_resolved_and_ambiguity_is_refused(self):
        scope = guest_scope("default_sinks", "one_sink")
        real, other = self.node(44, SINK, "Audio/Sink"), self.node(45, "other", "Audio/Sink")
        objects = [self.default(SINK), real, other, self.node(46, SINK, "Audio/Source")]
        self.assertEqual(scope["default_sinks"](objects), ([SINK], [real]))
        self.assertEqual(scope["one_sink"](objects), real)
        for bad in ([real], [self.default(SINK)], [self.default(SINK), real, real],
                    [self.default(SINK), self.default("other"), real, other]):
            with self.subTest(len(bad)), self.assertRaises(RuntimeError):
                scope["one_sink"](bad)

    def test_only_running_output_streams_count_as_playing(self):
        scope = guest_scope("playing_streams")
        objects = [self.node(50, "idle", "Stream/Output/Audio", "idle"), self.node(51, "rec", "Stream/Input/Audio"),
                   self.node(52, "play", "Stream/Output/Audio", **{"application.process.id": 7})]
        self.assertEqual(scope["playing_streams"](objects),
                         [{"id": 52, "node.name": "play", "application.process.id": 7}])

    def test_the_recorder_counts_as_linked_only_to_the_sink(self):
        scope = guest_scope("recorder_linked")
        link = {"type": "PipeWire:Interface:Link", "id": 9, "info": {"input-node-id": 60, "output-node-id": 44}}
        recorder = self.node(60, "rec", "Stream/Input/Audio")
        self.assertTrue(scope["recorder_linked"]([recorder, link], "rec", 44))
        self.assertFalse(scope["recorder_linked"]([recorder, link], "rec", 45))
        self.assertFalse(scope["recorder_linked"]([recorder], "rec", 44))
        self.assertFalse(scope["recorder_linked"]([link], "rec", 44))

    def test_pcm_levels(self):
        import hashlib
        scope = guest_scope("pcm_levels", array=__import__("array"), hashlib=hashlib, sys=sys)
        data = b"".join(v.to_bytes(2, "little", signed=True) for v in (0, 300, -400, 0))
        self.assertEqual(scope["pcm_levels"](data), {"bytes": 8, "sha256": hashlib.sha256(data).hexdigest(),
                                                     "peak": 400, "rms": 250.0})
        self.assertEqual(scope["pcm_levels"](b"")["peak"], 0)
        self.assertEqual(scope["pcm_levels"](bytes(4))["rms"], 0)

    def test_module_maps_lists_only_the_modules_own_files(self):
        scope = guest_scope("module_maps", pathlib=__import__("pathlib"))
        module = {"path": "/usr/lib/gtk-3.0/modules/libcanberra-gtk-module.so", "realpath": MODULE}
        maps = (f"7f00-7f01 r--p 00000000 00:1f 12   {MODULE}\n7f01-7f02 r-xp 00001000 00:1f 12   {MODULE}\n"
                "7f02-7f03 r--p 00000000 00:1f 13   /usr/lib/libcanberra-gtk3.so.0.1.9\n7f03-7f04 rw-p 0 00:00 0 \n")
        self.assertEqual(scope["module_maps"](maps, module), [MODULE])
        self.assertEqual(scope["module_maps"](maps.replace(MODULE, "/usr/lib/other.so"), module), [])

    def test_the_two_cases_differ_only_by_the_private_mount(self):
        scope = guest_scope("sound_command", pathlib=__import__("pathlib"), sys=sys, SELF="/probe",
                            OWNER=mock.Mock(pw_name="tuna-test"), session_env=lambda: ["GDK_BACKEND=wayland"],
                            sound_dir=lambda key: Path("/run") / key,
                            scene=lambda: {"x11_ready": True, "x11_display": ":3"})
        module = {"path": "/usr/lib/gtk-3.0/modules/libcanberra-gtk-module.so", "realpath": MODULE}
        present = scope["sound_command"]("k", "present", "wayland", module)
        absent = scope["sound_command"]("k", "absent", "wayland", module)
        self.assertEqual(present[0], "runuser")
        self.assertIn("GTK_MODULES=canberra-gtk-module", present)
        self.assertEqual(absent[-len(present):], present)
        self.assertEqual(absent[:4], ["unshare", "--mount", "--propagation", "private"])
        self.assertIn("/usr/lib/gtk-3.0/modules", absent)
        x11 = scope["sound_command"]("k", "present", "x11", module)
        self.assertLess(x11.index("GDK_BACKEND=wayland"), x11.index("GDK_BACKEND=x11"))
        self.assertIn("DISPLAY=:3", x11)

    def test_the_client_never_plays_a_sound_itself(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        client = ast.get_source_segment(source, next(n for n in ast.parse(source).body
                                                     if getattr(n, "name", None) == "sound_client"))
        for player in ("subprocess", "canberra-gtk-play", "os.system", "GSound", "Gst", "beep"):
            self.assertNotIn(player, client)

    def test_the_client_lets_the_module_play_before_it_makes_the_dialog(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        client = next(n for n in ast.parse(source).body if getattr(n, "name", None) == "sound_client")
        calls = [n for n in ast.walk(client) if isinstance(n, ast.Call)]
        dialog = next(n.lineno for n in calls if ast.unparse(n.func) == "Gtk.MessageDialog")
        enabled = {n.args[0].value: n.lineno for n in calls if ast.unparse(n.func) == "settings.set_property"
                   and ast.unparse(n.args[1]) == "True"}
        for name in ("gtk-enable-event-sounds", "gtk-enable-input-feedback-sounds"):
            with self.subTest(name):
                self.assertIn(name, enabled)
                self.assertLess(enabled[name], dialog)


class BalanceGuest(unittest.TestCase):
    """The guest's gates-balance action, on a stand-in PipeWire."""
    NAMES = ("default_sinks", "one_sink", "sink_receipt", "balance_reading", "balance")

    def setUp(self):
        self.volumes, self.muted, self.closed = [0.027, 0.216], True, []
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.saved = Path(tmp.name, "saved.json")

        def set_sink_volume(level, muted):
            self.volumes, self.muted = [level ** 3] * 2, muted

        def wait_for(predicate, _timeout, message):
            value = predicate()
            if not value:
                raise RuntimeError(message)
            return value
        self.scope = guest_scope(
            *self.NAMES, pathlib=__import__("pathlib"), pw_objects=self.objects, set_sink_volume=set_sink_volume,
            wait_for=wait_for, balance_saved=lambda _key: self.saved, owned_processes=lambda _name: [900],
            terminate=lambda pids, _what: self.closed.append(pids) or pids)

    def objects(self, routes=None):
        props = {"channelVolumes": self.volumes, "mute": self.muted}
        node = SoundGuest.node(44, SINK, "Audio/Sink", **{"device.id": 40, "card.profile.device": 3})
        node["info"]["params"]["Props"] = [props]
        routes = [{"index": 1, "device": 9, "direction": "Input", "props": {"channelVolumes": [1.0, 1.0]}},
                  {"index": 2, "device": 3, "direction": "Output", "props": props}] if routes is None else routes
        return [SoundGuest.default(SINK), node, {"id": 40, "info": {"props": {}, "params": {"Route": routes}}}]

    def test_the_reading_takes_the_sinks_own_active_route(self):
        reading = self.scope["balance_reading"](self.objects())
        self.assertEqual(reading["route"], {"device": 40, "index": 2, "port": 3, "volumes": [0.027, 0.216]})
        self.assertEqual((reading["node"], reading["muted"], reading["sink"]["defaults"]), ([0.027, 0.216], True, [SINK]))
        self.assertIsNone(self.scope["balance_reading"](self.objects(routes=[]))["route"])

    def test_release_restores_the_saved_level_and_mute_balanced_once(self):
        balance = self.scope["balance"]
        self.assertEqual(balance("start", "k")["node"], [0.125, 0.125])
        self.assertFalse(self.muted)
        self.volumes = [0.01, 0.1]
        self.assertTrue(balance("release", "k")["released"])
        for volume in self.volumes:
            self.assertAlmostEqual(volume, 0.216)
        self.assertTrue(self.muted)
        self.assertEqual(self.closed, [[900]])
        self.volumes = [0.3, 0.3]
        balance("release", "k")
        self.assertEqual((self.volumes, self.closed), ([0.3, 0.3], [[900]]), "nothing saved, nothing touched")

    def test_a_settings_that_will_not_exit_does_not_stop_the_restore(self):
        def stuck(_pids, _what):
            raise RuntimeError("Settings did not exit")
        self.scope["balance"]("start", "k")
        self.scope["terminate"] = stuck
        with self.assertRaisesRegex(RuntimeError, "did not exit"):
            self.scope["balance"]("release", "k")
        self.assertAlmostEqual(self.volumes[0], 0.216)
        self.assertTrue(self.muted)


class NetworkGuest(unittest.TestCase):
    """The guest's gates-network action, on a stand-in NetworkManager."""
    DEVICE, ACTIVE = "/org/freedesktop/NetworkManager/Devices/2", "/org/freedesktop/NetworkManager/ActiveConnection/1"

    def setUp(self):
        self.active, self.activated, self.closed, self.waits = WIRED, [], [], []
        self.devices = {"/lo": {"DeviceType": 32}, self.DEVICE: {
            "DeviceType": 1, "Interface": "enp0s2", "Driver": "virtio_net"}}
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.saved = Path(tmp.name, "saved.json")

        def nm_props(_bus, path=None, iface=None):
            if path is None:
                return {"Devices": list(self.devices)}
            if path == self.ACTIVE:
                if self.active is None:
                    raise RuntimeError("no such object")
                return {"Uuid": self.active["uuid"], "Id": self.active["id"], "Connection": self.active["path"]}
            state = {"State": 100 if self.active else 30, "StateReason": (100, 0) if self.active else (30, 39),
                     "ActiveConnection": self.ACTIVE if self.active else "/"}
            return {**state, **self.devices[path]}

        def nm_activate(_bus, connection, device):
            self.activated.append((connection, device))
            self.active = WIRED

        def wait_for(predicate, timeout, message):
            self.waits.append(timeout)
            value = predicate()
            if not value:
                raise RuntimeError(message)
            return value
        self.scope = guest_scope(
            "wired_reading", "wired_up", "network", "settings_unit", "start_unit_settings", "close_unit_settings",
            "network_session",
            "tail_lines", "journal_lines", NM_DEVICE_IFACE="device", NM_ACTIVE_IFACE="active",
            nm_system_bus=lambda: None, nm_props=nm_props, nm_activate=nm_activate, wait_for=wait_for,
            network_saved=lambda _key: self.saved,
            pathlib=__import__("pathlib"), OWNER=mock.Mock(pw_name="tuna-test", pw_uid=1000),
            settings_pid=lambda: 900, session_env=lambda: ["WAYLAND_DISPLAY=wayland-1", "GDK_BACKEND=wayland"],
            call_user=self.call_user, subprocess=mock.Mock(run=self.run_root),
            terminate=lambda pids, _what: self.closed.append(pids) or pids)
        self.running, self.user_calls, self.root_calls, self.unit_state = [], [], [], "not-found"
        self.scope["owned_processes"] = lambda _name: self.running

    def call_user(self, *command, timeout=15):
        self.user_calls.append(command)
        if command[0] == "systemd-run":
            self.running = [900]
        return self.unit_state if command[0] == "systemctl" else ""

    def run_root(self, command, **_options):
        self.root_calls.append(command)
        return mock.Mock(stdout="\n".join(f"line {n} " + "x" * 500 for n in range(40)))

    def test_the_reading_is_the_one_wired_device_and_its_connection(self):
        self.assertEqual(self.scope["network"]("read", "k"), network_reading())
        self.active = None
        self.assertEqual(self.scope["network"]("read", "k"), network_reading(None))
        # Gone between the two calls: no connection, not an error.
        self.devices[self.DEVICE]["ActiveConnection"] = self.ACTIVE
        self.assertIsNone(self.scope["network"]("read", "k")["connection"])
        self.devices["/second"] = {"DeviceType": 1}
        with self.assertRaisesRegex(RuntimeError, "2 wired devices"):
            self.scope["network"]("read", "k")

    def test_settings_opens_on_the_network_panel_and_no_other_action_exists(self):
        self.assertEqual(self.scope["network"]("settings", "k"), {"pid": 900})
        # In the user's own manager, so in no session of the guest agent's.
        self.assertEqual(self.user_calls, [(
            "systemd-run", "--user", "--quiet", "--collect", "--unit=tuna-vm-settings-k.service",
            "--setenv=WAYLAND_DISPLAY=wayland-1", "--setenv=GDK_BACKEND=wayland",
            "--setenv=XDG_CURRENT_DESKTOP=Tuna:GNOME", "gnome-control-center", "network")])
        with self.assertRaisesRegex(RuntimeError, "already running"):
            self.scope["network"]("settings", "k")
        with self.assertRaises(ValueError):
            self.scope["network"]("disconnect", "k")

    def test_the_sound_panel_is_still_launched_through_runuser(self):
        spawned, running = [], []

        def spawn_user(*command, log):
            spawned.append((command, log))
            running.append(900)
        scope = guest_scope("start_settings", "settings_log", "profile", pathlib=__import__("pathlib"),
                            spawn_user=spawn_user, owned_processes=lambda _name: running,
                            settings_pid=lambda: 900, wait_for=lambda predicate, *_: predicate())
        self.assertEqual(scope["profile"]("settings", "k"), {"pid": 900})
        self.assertEqual(spawned, [(("XDG_CURRENT_DESKTOP=Tuna:GNOME", "gnome-control-center", "sound"),
                                    "/run/tuna-vm-settings-k.log")])

    def test_the_logs_are_short_and_start_with_the_gate(self):
        network = self.scope["network"]
        network("start", "k")
        since = json.loads(self.saved.read_text())["since"]
        for action, matches in (("journal", ["_SYSTEMD_UNIT=NetworkManager.service", "_SYSTEMD_UNIT=polkit.service"]),
                                ("settings-log", ["_UID=1000", "_SYSTEMD_USER_UNIT=tuna-vm-settings-k.service"])):
            with self.subTest(action):
                lines = network(action, "k")["lines"]
                self.assertEqual((len(lines), max(map(len, lines))), (15, 320))
                self.assertIn(f"--since=@{since}", self.root_calls[-1])
                self.assertEqual(self.root_calls[-1][-2:], matches)

    def test_the_session_is_the_cgroups_own_or_the_users_display(self):
        for cgroup, asked, session in (
                ("0::/user.slice/user-1000.slice/session-3200.scope\n", ["show-session", "3200"], "3200"),
                ("0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.service\n",
                 ["show-user", "1000"], None)):
            with self.subTest(cgroup):
                self.root_calls.clear()
                self.scope["pathlib"] = mock.Mock(Path=lambda _path, text=cgroup: mock.Mock(read_text=lambda: text))
                found = self.scope["network"]("session", "k")
                self.assertEqual((found["pid"], found["cgroup"], found["session"]), (900, cgroup.strip()[3:], session))
                self.assertEqual(self.root_calls[0][1:3], asked)

    def test_release_leaves_no_settings_unit_behind(self):
        network = self.scope["network"]
        network("start", "k")
        network("settings", "k")
        self.unit_state = "loaded"
        with self.assertRaisesRegex(RuntimeError, "unit"):
            network("release", "k")
        self.assertEqual(self.closed, [[900]])
        self.assertFalse(self.saved.exists(), "the connection was still restored")

    def test_release_brings_the_saved_connection_back_only_when_it_is_not_up(self):
        network = self.scope["network"]
        self.assertEqual(network("release", "k"), {"released": True, "restored": None})
        self.assertEqual((self.closed, self.activated), ([], []), "nothing saved, nothing touched")
        for active, activated in ((WIRED, []), (None, [(WIRED["path"], self.DEVICE)]),
                                  (OTHER_WIRED, [(WIRED["path"], self.DEVICE)])):
            with self.subTest(active=active):
                self.active, self.activated = WIRED, []
                network("start", "k")
                with self.assertRaisesRegex(RuntimeError, "already exists"):
                    network("start", "k")
                self.active = active
                self.assertEqual(network("release", "k")["restored"], network_reading())
                self.assertEqual(self.activated, activated)
                self.assertFalse(self.saved.exists())
        # With 10 s for Settings to exit and 10 s for the call, below the lane's 60 s.
        self.assertLessEqual(max(self.waits), 30)

    def test_a_settings_that_will_not_exit_does_not_stop_the_restore(self):
        def stuck(_pids, _what):
            raise RuntimeError("Settings did not exit")
        self.scope["network"]("start", "k")
        self.active, self.scope["terminate"] = None, stuck
        with self.assertRaisesRegex(RuntimeError, "did not exit"):
            self.scope["network"]("release", "k")
        self.assertEqual(self.active, WIRED)


class UsersGuest(unittest.TestCase):
    """The guest's gates-users action, on a stand-in AccountsService."""

    def setUp(self):
        self.name, self.sets, self.running, self.user_calls = "Original", [], [], []
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.saved = Path(tmp.name, "saved.json")

        def set_name(_bus, path, name):
            self.sets.append((path, name))
            self.name = name

        def wait_for(predicate, timeout, message):
            value = predicate()
            if not value:
                raise RuntimeError(message)
            return value
        self.scope = guest_scope(
            "users", "settings_unit", "start_unit_settings", "close_unit_settings", nm_system_bus=lambda: None,
            accounts_user=lambda _bus: ("/user1000", users_reading(self.name)), accounts_set_real_name=set_name,
            users_saved=lambda _key: self.saved, wait_for=wait_for, session_env=lambda: ["WAYLAND_DISPLAY=w"],
            call_user=self.call_user, owned_processes=lambda _name: self.running, settings_pid=lambda: 900,
            terminate=lambda pids, _what: pids, OWNER=mock.Mock(pw_uid=1000),
            journal_lines=lambda since, *matches, width: list(matches))

    def call_user(self, *command, timeout=15):
        self.user_calls.append(command)
        if command[0] == "systemd-run":
            self.running = [900]
        return "not-found" if command[0] == "systemctl" else ""

    def test_settings_opens_on_users_in_the_session_users_own_manager(self):
        self.assertEqual(self.scope["users"]("settings", "k"), {"pid": 900})
        command = self.user_calls[0]
        self.assertEqual(command[:2], ("systemd-run", "--user"))
        self.assertEqual(command[-3:], ("gnome-control-center", "system", "users"))

    def test_release_puts_the_saved_name_back_only_when_it_changed(self):
        self.assertEqual(self.scope["users"]("release", "k"), {"released": True, "restored": None})
        self.assertEqual(self.scope["users"]("start", "k"), users_reading("Original"))
        with self.assertRaisesRegex(RuntimeError, "already exists"):
            self.scope["users"]("start", "k")
        self.name = "Tuna Renamed"
        self.assertEqual(self.scope["users"]("release", "k")["restored"], users_reading("Original"))
        self.assertEqual(self.sets, [("/user1000", "Original")])
        self.assertFalse(self.saved.exists())
        self.scope["users"]("start", "k")
        self.scope["users"]("release", "k")
        self.assertEqual(len(self.sets), 1, "an unchanged name is not written")

    def test_the_name_is_put_back_even_when_settings_does_not_close(self):
        self.scope["users"]("start", "k")
        self.name, self.running = "Tuna Renamed", [900]

        def stuck(*_):
            raise RuntimeError("Settings did not exit")
        self.scope["terminate"] = stuck
        with self.assertRaisesRegex(RuntimeError, "did not exit"):
            self.scope["users"]("release", "k")
        self.assertEqual(self.name, "Original")

    def test_the_guest_never_sets_the_name_under_test(self):
        for action in ("read", "start", "settings"):
            self.scope["users"](action, "k")
        self.assertEqual(self.sets, [])
        with self.assertRaises(ValueError):
            self.scope["users"]("set", "k")


class ProfileGuest(unittest.TestCase):
    """The pure part of the guest's gates-profile action."""
    @staticmethod
    def objects(active="output:analog-surround-51"):
        def node(ident, name, description, device, port):
            return {"id": ident, "info": {"props": {
                "media.class": "Audio/Sink", "node.name": name, "node.description": description,
                "device.id": device, "card.profile.device": port}}}
        profiles = [{"index": 0, "name": "off", "description": "Off"}, {"index": 1, **STEREO}, {"index": 2, **SURROUND}]
        route = {"index": 0, "direction": "Output", "description": "Analog Output", "available": "unknown",
                 "devices": [0, 1]}
        return [
            {"id": 30, "props": {"metadata.name": "default"}, "metadata": [
                {"subject": 0, "key": "default.audio.sink", "value": {"name": "usb"}},
                {"subject": 0, "key": "default.configured.audio.sink", "value": {"name": "old"}}]},
            {"id": 40, "info": {"props": {"media.class": "Audio/Device", "device.bus": "pci"}, "params": {"EnumRoute": [
                {**route, "description": "Line Out", "devices": [3]}, {**route, "available": "no", "devices": [3]},
                {**route, "direction": "Input", "devices": [3]}]}}},
            {"id": 70, "info": {"props": {"media.class": "Audio/Device", "device.bus": "usb", "device.name": CARD},
                                "params": {"EnumProfile": profiles, "EnumRoute": [route],
                                           "Profile": [p for p in profiles if p["name"] == active]}}},
            node(44, SINK, "Built-in Audio", 40, 3), node(71, "usb", "QEMU USB Audio 5.1", 70, 1)]

    def test_the_reading_names_the_card_its_profile_and_the_shells_rows(self):
        scope = guest_scope("metadata_name", "usb_card", "profile_reading")
        reading = scope["profile_reading"](self.objects())
        self.assertEqual(reading["card"], {"id": 70, "name": CARD, "active": SURROUND,
                                           "profiles": [{"name": "off", "description": "Off"}, STEREO, SURROUND]})
        self.assertEqual((reading["default"], reading["configured"], reading["default_device"]), ("usb", "old", 70))
        self.assertEqual(reading["outputs"],
                         ["Line Out \u2013 Built-in Audio", "Analog Output \u2013 QEMU USB Audio 5.1"])

    def test_no_usb_card_is_none_and_two_are_refused(self):
        scope = guest_scope("metadata_name", "usb_card", "profile_reading")
        hda = [obj for obj in self.objects() if obj["id"] != 70]
        self.assertIsNone(scope["profile_reading"](hda)["card"])
        with self.assertRaises(RuntimeError):
            scope["usb_card"](self.objects() + self.objects())

    def test_wireplumbers_stored_profile_is_read_by_card_name(self):
        scope = guest_scope("stored_profile")
        text = f"[default-profile]\nother=off\n{CARD}=output:analog-stereo\n{CARD}:eld=x\n"
        self.assertEqual(scope["stored_profile"](text, CARD), "output:analog-stereo")
        self.assertIsNone(scope["stored_profile"](text, "missing"))

    def test_the_stored_profile_and_the_boots_journal_need_neither_the_card_nor_the_attach_time(self):
        run = mock.Mock(return_value=mock.Mock(stdout="one\ntwo\n"))
        with tempfile.TemporaryDirectory() as home:
            scope = guest_scope("profile", "profile_stored", "stored_profile", "audio_journal", "journal_lines",
                                "tail_lines", pathlib=pathlib, subprocess=mock.Mock(run=run),
                                OWNER=mock.Mock(pw_dir=home, pw_uid=1000))
            self.assertEqual(scope["profile"]("stored", "missing", CARD), {"stored": None})
            state = Path(home, ".local/state/wireplumber/default-profile")
            state.parent.mkdir(parents=True)
            state.write_text(f"[default-profile]\n{CARD}={SURROUND['name']}\n")
            self.assertEqual(scope["profile"]("stored", "missing", CARD), {"stored": SURROUND["name"]})
            self.assertEqual(scope["profile"]("boot-journal", "missing"), {"lines": ["one", "two"]})
            command = run.call_args.args[0]
            self.assertIn("--boot", command)
            self.assertFalse([word for word in command if word.startswith("--since")])
            self.assertIn("_SYSTEMD_USER_UNIT=wireplumber.service", command)
            scope["audio_journal"](7)
            self.assertIn("--since=@7", run.call_args.args[0])
            self.assertNotIn("--boot", run.call_args.args[0])

    def control(self, takes, fails=False):
        """profile_control on a card that takes the profile set directly, or not."""
        active, calls = [STEREO["name"]], []

        def call_user(*command, timeout):
            calls.append(command)
            if fails:
                raise subprocess.CalledProcessError(1, command, stderr="Object '70' not found\n")
            active[0] = SURROUND["name"] if takes else active[0]

        def profile_read():
            return {"card": {"active": {"name": active[0]}}, "stored": None}
        scope = guest_scope("usb_card", "profile_control", "tail_lines", subprocess=subprocess,
                            time=mock.Mock(), call_user=call_user, profile_read=profile_read,
                            pw_objects=lambda: self.objects(active[0]))
        return scope["profile_control"](SURROUND["name"]), calls

    def test_the_direct_control_sets_the_profiles_own_index_and_reports_what_stayed(self):
        for takes, active in ((True, SURROUND), (False, STEREO)):
            with self.subTest(takes=takes):
                result, calls = self.control(takes)
                self.assertEqual(calls, [("wpctl", "set-profile", "70", "2")])
                self.assertEqual(result, {"device": 70, "index": 2, "before": STEREO["name"], "error": None,
                                          "active": active["name"], "stored": None})
        result, _ = self.control(True, fails=True)
        self.assertEqual((result["active"], result["error"]), (STEREO["name"], "Object '70' not found"))

    def test_log_tails_are_short(self):
        tail = guest_scope("tail_lines")["tail_lines"]("\n".join(f"{n} " + "x" * 500 for n in range(50)))
        self.assertEqual((len(tail), tail[-1][:3], max(map(len, tail))), (15, "49 ", 200))


def panel_frame(world):
    """A 1280x800 physical screendump with the hovered top-bar pill drawn."""
    width, height = 1280, 800
    pixels = bytearray(width * height * 3)
    scale = world.scale
    px, py = world.pointer
    if "panel-no-pill" not in world.quirks:
        for name, (lx, ly, lw, lh) in world.panel_controls().items():
            if lx <= px < lx + lw and ly <= py < ly + lh:
                inset = 0 if name == "Activities" else 3
                left = round((lx + inset) * scale)
                right = round((lx + lw - inset) * scale)
                top = round(3 * scale)
                bottom = round(29 * scale)
                for y in range(top, min(height, bottom)):
                    for x in range(max(0, left), min(width, right)):
                        pixels[(y * width + x) * 3:(y * width + x) * 3 + 3] = bytes((43, 43, 43))
                break
    return width, height, bytes(pixels)


def run_panel_layout_world(quirks=()):
    world, clock, records = World(quirks), Clock(), {}
    with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
            mock.patch("time.monotonic", clock.monotonic):
        shell.run_panel_layout(FakeQmp(world), FakeAgent(world), out,
                               lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                               lambda _path: panel_frame(world))
        saved = json.loads(Path(out, "panel-layout", "panel-layout.json").read_text())
    return records, world, saved


def run_status_click_world(quirks=()):
    world, clock, records = World(quirks), Clock(), {}
    qmp = FakeQmp(world)

    def with_tablet(body):
        before, qmp.mouse = qmp.mouse, "QEMU HID Tablet"
        try:
            body()
        finally:
            qmp.mouse = before
    with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
            mock.patch("time.monotonic", clock.monotonic):
        shell.run_status_click(qmp, FakeAgent(world), out,
                               lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                               lambda _path: panel_frame(world), with_tablet)
        saved = json.loads(Path(out, "status-click", "status-click.json").read_text())
    return *records[shell.STATUS_CLICK_GATE], world, saved


class StatusClick(unittest.TestCase):
    """V-PANEL-STATUS-CLICK (#1994): the pointer path to Quick Settings."""

    def test_every_point_opens_and_the_desktop_is_put_back(self):
        ok, detail, world, saved = run_status_click_world()
        self.assertTrue(ok, detail)
        self.assertIn("(1240, 12)", detail)
        self.assertFalse(world.qs)
        self.assertIs(world.muted, World().muted, "the mute state is put back")
        cases = [(row["case"], row["mouse"]) for row in saved["clicks"]]
        self.assertEqual(cases[0], ("tour-routing", "QEMU Virtio Mouse"))
        self.assertEqual(cases[-1], ("osd-showing", "QEMU HID Tablet"))
        for row in saved["clicks"]:
            self.assertEqual(row["osd_showing"], row["case"] == "osd-showing", row)
        tablet = [row["point"] for row in saved["clicks"] if row["case"] == "tablet"]
        self.assertEqual(tablet[0], [1240, 12])
        self.assertGreaterEqual(len(tablet), 5)

    def test_a_gap_between_the_icons_fails_and_names_what_opens(self):
        ok, detail, _, saved = run_status_click_world({"status-gap"})
        self.assertFalse(ok)
        self.assertIn("(1240, 12) missed 2 of 2", detail)
        self.assertIn("(1224, 12) opened 2 of 2", detail)
        self.assertEqual(len(saved["clicks"]), 2 + 2 * len(saved["points"]))

    def test_a_dead_button_fails(self):
        ok, detail, _, _ = run_status_click_world({"status-dead"})
        self.assertFalse(ok)
        self.assertIn("no point opened", detail)

    def test_an_osd_or_routing_miss_is_named_without_failing_the_hit_target(self):
        ok, detail, _, _ = run_status_click_world({"osd-takes-press"})
        self.assertTrue(ok, detail)
        self.assertIn("osd-showing: missed, pointer at (1240, 12)", detail)
        ok, detail, _, _ = run_status_click_world({"routing-loses-motion"})
        self.assertTrue(ok, detail)
        self.assertIn("tour-routing: missed, pointer at (640, 400)", detail)
        self.assertIn("osd-showing: opened", detail)

    def test_an_osd_that_never_leaves_fails(self):
        ok, detail, _, _ = run_status_click_world({"osd-stuck"})
        self.assertFalse(ok)
        self.assertIn("OSD", detail)

    def test_the_lane_runs_it_after_the_tour_and_defaults_it(self):
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        # media_volume_ok reads the boot's first five volume changes: the tour's.
        self.assertLess(lane.index("tour_info = timed_tour("), lane.index("run_status_click("))
        self.assertIn("run_lifecycle(qmp, agent, out, serial_path, record,", lane[lane.index("run_status_click("):])
        self.assertIn("results.setdefault(STATUS_CLICK_GATE", lane)


class PanelLayout(unittest.TestCase):
    def test_top_bar_tree_picks_outer_button_and_rejects_unnested_duplicates(self):
        nodes = [
            {"role": "toggle button", "name": "Activities", "toplevel": "Top Bar", "depth": 2,
             "extents": [3, 3, 66, 26]},
            {"role": "button", "name": "Date and Time", "toplevel": "Top Bar", "depth": 2,
             "extents": [578, 0, 125, 32]},
            {"role": "toggle button", "name": "Date and Time", "toplevel": "Top Bar", "depth": 3,
             "extents": [581, 3, 119, 26]},
            {"role": "button", "name": "System", "toplevel": "Top Bar", "depth": 2,
             "extents": [1176, 0, 104, 32]},
            {"role": "toggle button", "name": "System", "toplevel": "Top Bar", "depth": 3,
             "extents": [1179, 3, 98, 26]},
        ]
        tree = shell.top_bar_tree(nodes, [0, 0, 1280, 32])
        buttons = [n for n in tree if n["role"] in ("push button", "toggle button")]
        self.assertEqual([(n["name"], n["bounds"]) for n in buttons], [
            ("Activities", [3, 3, 66, 26]),
            ("Date and Time", [578, 0, 125, 32]),
            ("System", [1176, 0, 104, 32]),
        ])
        bad = nodes + [{"role": "button", "name": "System", "toplevel": "Top Bar", "depth": 2,
                        "extents": [900, 0, 104, 32]}]
        with self.assertRaises(shell.GateError):
            shell.top_bar_tree(bad, [0, 0, 1280, 32])

    def test_v_panel_layout_passes_at_100_and_125_and_restores_scale(self):
        records, world, saved = run_panel_layout_world()
        ok, detail = records[shell.PANEL_LAYOUT_GATE]
        self.assertTrue(ok, detail)
        self.assertIn("100%:", detail)
        self.assertIn("125%:", detail)
        self.assertEqual(world.scale, 1.0)
        self.assertIn("scale_100", saved)
        self.assertIn("scale_125", saved)

    def test_v_panel_layout_catches_breakage_and_always_restores_scale(self):
        cases = {
            "panel-clock-off-100": "output's centre",
            "panel-clock-off-125": "output's centre",
            "panel-activities-inset": "left edge",
            "panel-system-inset": "right edge",
            "panel-wrong-order": "reads ['System', 'Date and Time', 'Activities']",
            "panel-no-pill": "no hover fill",
        }
        for quirk, fragment in cases.items():
            with self.subTest(quirk):
                records, world, _ = run_panel_layout_world({quirk})
                ok, detail = records[shell.PANEL_LAYOUT_GATE]
                self.assertFalse(ok, detail)
                self.assertIn(fragment, detail)
                self.assertEqual(world.scale, 1.0)

    def test_scale_restore_failure_records_fail_and_raises(self):
        world, clock, records = World(), Clock(), {}
        agent = FakeAgent(world)
        original = agent.run

        def failing_restore(action, *args, timeout=30):
            if action == "gates-scale" and args == ("set", "1.0"):
                return {"gates_error": "RuntimeError: display config locked"}
            return original(action, *args, timeout=timeout)

        agent.run = failing_restore
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", clock.sleep), \
                mock.patch("time.monotonic", clock.monotonic), self.assertRaises(RuntimeError) as raised:
            shell.run_panel_layout(FakeQmp(world), agent, out,
                                   lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                                   lambda _path: panel_frame(world))
        self.assertIn("scale restore failed", str(raised.exception))
        ok, detail = records[shell.PANEL_LAYOUT_GATE]
        self.assertFalse(ok)
        self.assertIn("scale restore failed", detail)

    def test_portal_server_redirects_then_answers_online(self):
        import http.client
        import subprocess
        import time
        source = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates"
        address = "127.0.0.2"  # not the default loopback: the server must use the address it is given
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "address").write_text(address)
            runner = (
                "import ast, json, os, pathlib, signal, sys, time\n"
                f"src = pathlib.Path({str(source)!r}).read_text()\n"
                "tree = ast.parse(src)\n"
                "body = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in ('portal_urls', 'portal_http_server', 'portal_server')]\n"
                "scope = {'json': json, 'os': os, 'signal': signal, 'time': time,\n"
                f"         'portal_dir': lambda _k: pathlib.Path({tmp!r})}}\n"
                "exec(compile(ast.Module(body=body, type_ignores=[]), 'probe', 'exec'), scope)\n"
                "scope['portal_server']('0123456789abcdef')\n"
            )
            proc = subprocess.Popen([sys.executable, "-c", runner])
            try:
                ready = Path(tmp, "ready.json")
                for _ in range(100):
                    if ready.exists():
                        break
                    time.sleep(0.05)
                self.assertTrue(ready.exists(), "portal_server never wrote ready.json")
                port = json.loads(ready.read_text())["port"]
                self.assertEqual(json.loads(ready.read_text())["address"], address)

                conn = http.client.HTTPConnection(address, port, timeout=5)
                conn.request("GET", "/nm-check")
                resp = conn.getresponse()
                resp.read()
                conn.close()
                self.assertEqual(resp.status, 302)
                self.assertEqual(resp.getheader("Location"), f"http://{address}:{port}/portal")

                conn = http.client.HTTPConnection(address, port, timeout=5)
                conn.request("GET", "/portal")
                resp = conn.getresponse()
                body = resp.read().decode()
                conn.close()
                self.assertEqual(resp.status, 200)
                self.assertIn("Hotspot Login", body)

                Path(tmp, "mode").write_text("online")
                conn = http.client.HTTPConnection(address, port, timeout=5)
                conn.request("GET", "/nm-check")
                resp = conn.getresponse()
                body = resp.read().decode()
                conn.close()
                self.assertEqual(resp.status, 200)
                self.assertEqual(resp.getheader("X-NetworkManager-Status"), "online")
                self.assertEqual(body, "NetworkManager is online")

                rows = [json.loads(line) for line in Path(tmp, "requests.jsonl").read_text().splitlines()]
                self.assertEqual([(r["path"], r["status"]) for r in rows],
                                 [("/nm-check", 302), ("/portal", 200), ("/nm-check", 200)])
            finally:
                proc.terminate()
                proc.wait(timeout=5)


if __name__ == "__main__":
    unittest.main()
