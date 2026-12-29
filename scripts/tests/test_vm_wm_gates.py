"""Harness logic of the installed window-manager gates (V-WINDOW-MENU,
V-X11-INPUT-FOCUS, V-X11-ICONIC, V-X11-RESTART, V-WORKSPACES-FIXED,
V-WM-KEYS, V-MODAL-DIM, V-A11Y-DWELL, V-FOCUS-MODES, V-FOCUS-CLICK, V-FOCUS-X11,
V-X11-CLEANUP;
scripts/lib/vm_wm_gates.py).

The checkers are tested against observations of the behaviour each gate
proves and of the behaviour before it existed (X input focus left at
PointerRoot, WM_STATE never set to IconicState, no Xwayland restart, no
window menu, X socket and lock left behind). The lifecycle gates then
run end to end against a simulated session, once as Tuna Desktop behaves
and once per old behaviour: each old behaviour fails its own gate and
leaves the others passing (the window menu also serves V-X11-ICONIC's Hide
step). The guest's Xlib client and reader run against a real X server
(Xvfb) when one is installed.
"""
import contextlib
import importlib.machinery
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_desktop_gates as base  # noqa: E402
import vm_wm_gates as wm  # noqa: E402

GUEST = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-wm-gates"
PRIMARY = {"name": "Virtual-1", "primary": True, "rect": [0, 0, 1280, 800]}
BAR = {"namespace": "tuna-panel", "rect": [0, 0, 1280, 32]}
LAYER = [0, 0, 1280, 800]
ROWS = ("Take Screenshot", "Hide", "Maximize", "Move", "Resize", "Always on Top",
        "Always on Visible Workspace", "Move to Workspace Right", "Close")


# The top bar's chooser: its button, and the popover the compositor maps,
# whose rows are centred in it.
DWELL_ORIGINAL = {"dwell-click-enabled": "false", "dwell-mode": "gesture", "dwell-time": "0.80000000000000004",
                  "dwell-threshold": "15"}
# The user's own focus policy, not GNOME's defaults: click focus ignores the
# auto-raise pair, and no gate before the focus gates needs a raise or a drag.
FOCUS_ORIGINAL = {"focus-mode": "click", "auto-raise": "true", "auto-raise-delay": "700",
                  "raise-on-click": "false", "mouse-button-modifier": "<Control><Super>",
                  "resize-with-right-button": "true"}
# The user's own window keys: Dakota's show-desktop, the rest as GNOME ships them.
KEYS_ORIGINAL = {"switch-to-workspace-3": "@as []", "move-to-workspace-3": "@as []",
                 "switch-to-workspace-12": "@as []", "toggle-above": "@as []",
                 "toggle-on-all-workspaces": "@as []", "show-desktop": "['<Super>d']"}
MULTITASKING_ORIGINAL = {"num-workspaces": "4", "dynamic-workspaces": "true", "workspaces-only-on-primary": "false"}
FOCUS_MODIFIERS = {"<Super>": 64, "<Alt>": 8, "<Control><Super>": 68}
MODIFIER_KEYS = {64: {"meta_l"}, 8: {"alt"}, 68: {"ctrl", "meta_l"}}
DWELL_BUTTON, DWELL_POPUP = [1000, 0, 40, 32], [930, 36, 180, 164]
CLICK_TYPES = ("Single Click", "Double Click", "Drag", "Secondary Click")


def menu_nodes(x, y, maximized=False, labels=ROWS, insensitive=()):
    """The shell's window menu as AT-SPI shows it: each row a button and the
    label inside it, both named by the row, in the menu's own toplevel."""
    nodes = []
    for index, label in enumerate(labels):
        if label == "Maximize" and maximized:
            label = "Restore"
        sensitive = label not in insensitive and not (label == "Always on Top" and maximized)
        rect = [x, y + 7 + index * 30, 220, 30]
        nodes.append({"name": label, "role": "button", "toplevel": wm.MENU_FRAME, "showing": True,
                      "sensitive": sensitive, "extents": rect})
        nodes.append({"name": label, "role": "label", "toplevel": wm.MENU_FRAME, "showing": True,
                      "sensitive": True, "extents": [rect[0] + 30, rect[1] + 6, 120, 18]})
    return {"nodes": nodes}


# A critical banner's own Close (run 46218930518: the updater's "Updates
# failed" banner), in the shell's Notifications toplevel.
BANNER_CLOSE = {"name": "Close", "role": "button", "toplevel": "Notifications", "showing": True,
                "sensitive": True, "extents": [460, 40, 24, 24]}


class Menu(unittest.TestCase):
    def test_rows_nest_button_and_label_and_take_the_buttons_state(self):
        rows = wm.menu_rows(menu_nodes(100, 100, maximized=True))
        self.assertEqual(rows["Hide"]["rect"], [100, 137, 220, 30])
        self.assertFalse(rows["Always on Top"]["sensitive"])
        self.assertTrue(rows["Restore"]["sensitive"])
        apart = menu_nodes(100, 100)
        apart["nodes"].append({**apart["nodes"][2], "extents": [600, 600, 220, 30]})
        with self.assertRaises(base.GateError):
            wm.menu_rows(apart)

    def test_only_the_menus_own_toplevel_counts(self):
        """Another toplevel's showing Close neither breaks the menu's rows
        nor stands in for them; rows without the menu's toplevel are not
        the menu's."""
        menu = menu_nodes(100, 100)
        menu["nodes"].append(BANNER_CLOSE)
        self.assertEqual(wm.menu_rows(menu), wm.menu_rows(menu_nodes(100, 100)))
        self.assertEqual(wm.menu_problems(wm.menu_rows(menu), False), [])
        banner_only = {"nodes": [BANNER_CLOSE] + [n for n in menu_nodes(100, 100)["nodes"] if n["name"] != "Close"]}
        self.assertNotIn("Close", wm.menu_rows(banner_only))
        self.assertTrue(wm.menu_problems(wm.menu_rows(banner_only), False))
        untagged = {"nodes": [{k: v for k, v in n.items() if k != "toplevel"} for n in menu_nodes(100, 100)["nodes"]]}
        self.assertEqual(wm.menu_rows(untagged), {})

    def test_gnome_51_rows_in_order(self):
        self.assertEqual(wm.menu_problems(wm.menu_rows(menu_nodes(100, 100)), False), [])
        self.assertEqual(wm.menu_problems(wm.menu_rows(menu_nodes(100, 100, maximized=True)), True), [])

    def test_wrong_menus_are_refused(self):
        normal = wm.menu_rows(menu_nodes(100, 100))
        # A menu without GNOME's rows: no window menu at all, or an app's own.
        self.assertTrue(wm.menu_problems({}, False))
        self.assertTrue(wm.menu_problems(wm.menu_rows(menu_nodes(100, 100, labels=ROWS[1:])), False))
        # Maximized but still offering Maximize, Always on Top not greyed out.
        self.assertTrue(wm.menu_problems(normal, True))
        self.assertTrue(wm.menu_problems(wm.menu_rows(menu_nodes(100, 100, maximized=True)), False))
        # Out of order, or a row greyed out that GNOME offers.
        shuffled = dict(normal, Close={"rect": [100, 50, 220, 30], "sensitive": True})
        self.assertTrue(any("order" in p for p in wm.menu_problems(shuffled, False)))
        greyed = wm.menu_rows(menu_nodes(100, 100, insensitive=("Hide",)))
        self.assertTrue(any("Hide is greyed out" in p for p in wm.menu_problems(greyed, False)))

    def test_row_point_is_the_overlay_origin_plus_extents(self):
        rows = wm.menu_rows(menu_nodes(100, 100))
        self.assertEqual(wm.menu_point(rows, [1280, 0, 1280, 800], "Hide"), (1490, 152))
        with self.assertRaises(base.GateError):
            wm.menu_point(wm.menu_rows(menu_nodes(100, 100, maximized=True)), LAYER, "Always on Top")
        with self.assertRaises(base.GateError):
            wm.menu_point(rows, [0, 0, 200, 200], "Close")
        self.assertEqual(wm.menu_layer({"layers": [BAR, {"namespace": wm.MENU_NAMESPACE, "rect": LAYER}]}), LAYER)
        self.assertIsNone(wm.menu_layer({"layers": [BAR]}))


class X11(unittest.TestCase):
    def test_x_focus_is_the_window_itself(self):
        self.assertEqual(wm.x_focus_problems({"focus": 0x200001}, 0x200001), [])
        # Before: PointerRoot, keys go to whatever X window is under the pointer.
        self.assertIn("PointerRoot", wm.x_focus_problems({"focus": 1}, 0x200001)[0])
        self.assertIn("None", wm.x_focus_problems({"focus": 0}, 0x200001)[0])
        self.assertTrue(wm.x_focus_problems({"focus": 0x400001}, 0x200001))

    def test_iconic_state_follows_minimize(self):
        iconic = {"wm_state": "Iconic", "net_wm_state": ["_NET_WM_STATE_HIDDEN"]}
        normal = {"wm_state": "Normal", "net_wm_state": ["_NET_WM_STATE_FOCUSED"]}
        self.assertEqual(wm.iconic_problems(iconic, True), [])
        self.assertEqual(wm.iconic_problems(normal, False), [])
        # Before #1078: a minimized X11 window was never told so.
        self.assertEqual(len(wm.iconic_problems(normal, True)), 2)
        self.assertTrue(wm.iconic_problems({"wm_state": "Iconic", "net_wm_state": []}, True))
        self.assertTrue(wm.iconic_problems({"wm_state": "Normal", "net_wm_state": ["_NET_WM_STATE_HIDDEN"]}, False))
        self.assertTrue(wm.iconic_problems({"wm_state": None, "net_wm_state": []}, False))

    def observed(self, xwayland, windows, ready=True, display=":0", xim=()):
        return {"xwayland": list(xwayland), "xim": list(xim),
                "scene": {"x11_ready": ready, "x11_display": display, "windows": windows}}

    def test_restart_replaces_the_server_and_keeps_native_windows(self):
        native = [{"id": 1, "x11_window_id": None}, {"id": 2, "x11_window_id": None}]
        before = self.observed([500], native + [{"id": 7, "x11_window_id": 77}], xim=[501])
        good = self.observed([600], native, xim=[601])
        self.assertEqual(wm.restart_problems(before, good, 77), [])
        cases = {
            "no restart": self.observed([], native, ready=False, xim=[]),
            "same server": self.observed([500], native, xim=[601]),
            "stale X11 window": self.observed([600], native + [{"id": 7, "x11_window_id": 77}], xim=[601]),
            "native window lost": self.observed([600], native[:1], xim=[601]),
            "display moved": self.observed([600], native, display=":1", xim=[601]),
            "XIM not restarted": self.observed([600], native, xim=[]),
            "old XIM survived": self.observed([600], native, xim=[501, 601]),
        }
        for name, after in cases.items():
            with self.subTest(name):
                self.assertTrue(wm.restart_problems(before, after, 77))
        # No XIM helper before: none is required after.
        self.assertEqual(wm.restart_problems({**before, "xim": []}, self.observed([600], native), 77), [])


class Cleanup(unittest.TestCase):
    RUNNING = ["/tmp/.X11-unix/X2", "/tmp/.X2-lock"]

    def test_the_sessions_socket_and_lock_go_with_it(self):
        self.assertEqual(wm.cleanup_problems(self.RUNNING, []), [])
        # Before G-X11-CLEANUP: the socket, the lock, or both outlive the session.
        for left in (self.RUNNING, self.RUNNING[:1], self.RUNNING[1:]):
            with self.subTest(left):
                self.assertTrue(wm.cleanup_problems(self.RUNNING, left))
        # Nothing reserved while it ran proves nothing about its end.
        self.assertTrue(wm.cleanup_problems([], []))
        self.assertTrue(wm.cleanup_problems(self.RUNNING[:1], []))

    def record(self, during, ended, afters):
        replies = iter(afters)
        agent = type("Agent", (), {"run": lambda self, action: {"owned": next(replies)}})()
        records = {}
        with tempfile.TemporaryDirectory() as evidence, simulated_time():
            wm.record_x11_cleanup(agent, during, ended, lambda n, ok, d: records.__setitem__(n, (ok, d)), evidence)
            saved = json.loads(Path(evidence, "x11-cleanup.json").read_text())
        return records[wm.CLEANUP_GATE], saved

    def test_recorded_after_log_out(self):
        (ok, _), saved = self.record({"owned": self.RUNNING}, True, [self.RUNNING[1:], []])
        self.assertTrue(ok)
        self.assertEqual(saved["after"], [])
        (ok, detail), _ = self.record({"owned": self.RUNNING}, True, [self.RUNNING] * 40)
        self.assertFalse(ok)
        self.assertIn("survived", detail)
        (ok, detail), _ = self.record({"owned": self.RUNNING}, False, [])
        self.assertFalse(ok)
        self.assertIn("never ended", detail)
        (ok, detail), _ = self.record({"gates_error": "RuntimeError: no tmp"}, True, [])
        self.assertFalse(ok)
        self.assertIn("no tmp", detail)


# ---- a simulated session ---------------------------------------------------

class Session:
    """A compositor, shell and X server as the gates observe them through
    the guest probe, driven only by the lane's QMP input. `old` names one
    behaviour from before the gated feature."""
    def __init__(self, old=None):
        self.old = old
        self.native = [{"id": i, "app_id": f"native{i}", "x11_window_id": None, "workspace": 0,
                        "rect": [40 * i, 60, 400, 300]} for i in (1, 2, 3)]
        self.windows = list(self.native)
        self.focused, self.mru = 3, [3, 2, 1]
        self.minimized, self.above = set(), set()
        self.overview = False
        self.menu = None  # (window id, x, y)
        self.x11 = {}  # role -> fixture
        self.xwayland, self.next_pid, self.next_id = [], 900, 20
        self.ready = True
        self.gtk_alive = False
        self.pointer = (0, 0)
        self.keys_sent = []
        self.settings = dict(MULTITASKING_ORIGINAL)
        self.keybindings = dict(KEYS_ORIGINAL)
        self.desktop_shown = {}  # workspace -> what show-desktop hid there
        self.slots = [0]
        self.active = 0
        self.attach_modal = "false"  # the user's own value, not GNOME's default
        self.dialog_open = False
        # The main fixture's first listing: drawn at once, or first at the
        # compositor's provisional 800x600 with no buffer, then placed at
        # its own size ("late buffer", run 46216730804), or never drawn.
        self.start = "drawn"
        # Hover click: the user's own values, not GNOME's defaults.
        self.dwell_settings = dict(DWELL_ORIGINAL)
        self.click_type, self.dwell_clicks = "primary", 0
        self.dwell = None  # (starts, ends) of the running dwell
        self.gesture_ends = None
        self.chooser_open = False
        self.launched = {"presses": 0, "releases": 0, "last_button": 0}
        self.started = set()
        self.retired = []  # the launched fixture's counts when it was stopped
        # The focus policy, stacking bottom to top, and what is held down.
        self.focus_settings = dict(FOCUS_ORIGINAL)
        self.stacking = [w["id"] for w in self.native]
        self.auto_raise = None  # (window id, due)
        self.under = None  # the window the pointer last crossed into
        self.held = set()
        self.grab = None  # (window id, pointer at the press, window rectangle, resizing)
        self.fixture_rects = {"modal-parent": [320, 206, 640, 420], "launched": [320, 206, 640, 420]}

    # focus policy (crates/compositor/src/focus_policy.rs)
    def focus_policy(self):
        read = {**self.focus_settings, **({"focus-mode": "click"} if self.old == "ignores focus-mode" else {})}
        return {"focus_mode": read["focus-mode"], "auto_raise": read["auto-raise"] == "true",
                "auto_raise_delay_ms": int(read["auto-raise-delay"]),
                "raise_on_click": read["raise-on-click"] == "true",
                "modifier": FOCUS_MODIFIERS[read["mouse-button-modifier"]],
                "resize_with_right_button": read["resize-with-right-button"] == "true"}

    def window_at(self, x, y):
        for ident in reversed(self.stacking):
            window = next((w for w in self.windows if w["id"] == ident), None)
            if (window and window["workspace"] == self.active and ident not in self.minimized
                    and base.inside((x, y), window["rect"])):
                return ident
        return None

    def raise_window(self, ident):
        self.stacking = [i for i in self.stacking if i != ident] + [ident]

    def crossing(self):
        under, before = self.window_at(*self.pointer), self.under
        self.under = under
        policy = self.focus_policy()
        if self.old == "hover focuses in click mode" and under is not None:
            self.focus(under)
        if under == before or policy["focus_mode"] == "click" or self.old == "hover never focuses":
            return
        if under is None:
            if policy["focus_mode"] == "mouse" and self.old != "mouse keeps focus":
                self.focused = None
            if self.old == "sloppy drops focus":
                self.focused = None
            return
        self.focus(under)
        if self.old == "sloppy raises":
            self.raise_window(under)
        if policy["auto_raise"] and self.old != "never auto-raises":
            delay = 0 if self.old == "auto-raises at once" else policy["auto_raise_delay_ms"] / 1000
            self.auto_raise = (under, base.time.monotonic() + delay)

    def button(self, name, down):
        if not down:
            self.held.discard(name)
            self.grab = None
            return
        ident = self.window_at(*self.pointer)
        keys, wanted = self.held & {"meta_l", "alt", "ctrl"}, self.focus_policy()["modifier"]
        self.held.add(name)
        if ident is None:
            return
        x11 = self.window(ident)["x11_window_id"] is not None
        modifier = 64 if self.old == "ignores the modifier" or (x11 and self.old == "X11 ignores the modifier") else wanted
        self.focus(ident)
        if keys == MODIFIER_KEYS[modifier] or (self.old == "keeps Super" and keys == {"meta_l"}):
            self.raise_window(ident)
            rect = list(self.window(ident)["rect"])
            if name == "left":
                self.grab = (ident, self.pointer, rect, False)
                return
            resizes = {"ignores resize-with-right-button": False, "always resizes with the right button": True}.get(
                self.old, self.focus_policy()["resize_with_right_button"])
            if not resizes or self.old == "resizes under the menu":
                self.open_menu(ident, *self.pointer)
            if resizes:
                assert all(self.pointer[axis] > rect[axis] + 2 * rect[axis + 2] / 3 for axis in (0, 1)), "corner"
                self.grab = (ident, self.pointer, rect, True)
        elif (self.focus_policy()["raise_on_click"] or self.old == "ignores raise-on-click"
              or (x11 and self.old == "X11 ignores raise-on-click")):
            self.raise_window(ident)

    def key(self, name, down):
        (self.held.add if down else self.held.discard)(name)

    # hover click, on the simulated clock
    def dwell_on(self):
        return self.dwell_settings["dwell-click-enabled"] == "true" and self.old != "ignores hover click"

    def motion(self, x, y):
        self.advance()
        if (x, y) == self.pointer:
            return  # the kernel drops an unchanged absolute position
        self.pointer = (x, y)
        if self.grab:
            ident, start, rect, resizing = self.grab
            first = 2 if resizing and self.old != "resizes by moving" else 0
            self.window(ident)["rect"][first:first + 2] = [rect[first] + x - start[0], rect[first + 1] + y - start[1]]
        else:
            self.crossing()
        self.dwell = None
        if self.dwell_on() and self.gesture_ends is None:
            self.arm_dwell(base.time.monotonic())

    def arm_dwell(self, now):
        self.dwell = (now + 0.1, now + 0.1 + float(self.dwell_settings["dwell-time"]))

    def press_fixture(self, button):
        if any(w["id"] == 16 and base.inside(self.pointer, w["rect"]) for w in self.windows):
            self.launched["presses"] += 1
            self.launched["releases"] += 1
            self.launched["last_button"] = button

    def advance(self):
        now = base.time.monotonic()
        if self.auto_raise and now >= self.auto_raise[1]:
            if self.under == self.auto_raise[0]:
                self.raise_window(self.under)
            self.auto_raise = None
        if not self.dwell_on():
            self.dwell = self.gesture_ends = None
            return
        if self.gesture_ends is not None and now >= self.gesture_ends:
            self.gesture_ends = None
        if self.dwell is None or now < self.dwell[1]:
            return
        ended, self.dwell = self.dwell[1], None
        if self.dwell_settings["dwell-mode"] == "gesture":
            self.gesture_ends = ended + float(self.dwell_settings["dwell-time"])
            return
        self.dwell_clicks += 1
        self.press_fixture({"primary": 1, "secondary": 3}[self.click_type])
        self.click_type = "primary"
        if self.old == "dwells twice" and self.dwell_clicks == 1:
            self.arm_dwell(now)

    def dwell_scene(self):
        """The snapshot's hover-click state, and the pie timer's layer."""
        self.advance()
        dwelling = self.dwell is not None and base.time.monotonic() >= self.dwell[0]
        gesture = self.gesture_ends is not None
        x, y = self.pointer
        pie = [{"namespace": wm.PIE_NAMESPACE, "rect": [x - 60, y - 60, 120, 120]}]
        crosshair = gesture and self.old != "no crosshair"
        return {"input_aids": {"pointer": {
                    "dwell_click": self.dwell_on(), "dwell_gesture": self.dwell_settings["dwell-mode"] == "gesture",
                    "dwell_ms": round(float(self.dwell_settings["dwell-time"]) * 1000), "click_type": self.click_type,
                    "dwelling": dwelling, "gesture": gesture, "dwell_clicks": self.dwell_clicks}},
                "cursor": {"name": "crosshair", "source": "gesture"} if crosshair
                else {"name": "default", "source": "client"},
                "pointer_position": [x, y]}, pie if (dwelling or gesture) and self.old != "no pie" else []

    def chooser_nodes(self):
        """The top bar's Dwell Click button and, open, its popover's rows:
        GTK gives those in the popover's own frame, shadow included."""
        if not (self.dwell_on() and self.dwell_settings["dwell-mode"] == "window"):
            return []
        nodes = [{"role": "toggle button", "name": "Dwell Click", "toplevel": "Top Bar", "extents": DWELL_BUTTON}]
        if self.chooser_open:
            for index, label in enumerate(CLICK_TYPES):
                rect = [30, 40 + 36 * index, 160, 36]
                nodes += [{"role": "button", "name": label, "toplevel": "Top Bar", "extents": rect},
                          {"role": "label", "name": label, "toplevel": "Top Bar", "extents": [70, rect[1] + 8, 90, 20]}]
        return nodes

    # compositor model
    def scene(self):
        previews = [{"id": w["id"], "rect": [100 + 200 * n, 300, 180, 120]}
                    for n, w in enumerate(self.windows)] if self.overview else []
        aids, pie = self.dwell_scene()
        bar = {**BAR, "popups": [{"rect": DWELL_POPUP}] if self.chooser_open else []}
        layers = [bar] + ([{"namespace": wm.MENU_NAMESPACE, "rect": LAYER}] if self.menu else []) + pie
        windows = [{**{k: v for k, v in w.items() if k != "unbuffered"}, "rect": list(w["rect"]),
                    "buffer_rect": None if w.get("unbuffered") else w["rect"]} for w in self.windows]
        return {**aids, "windows": windows, "focused": self.focused, "focus_policy": self.focus_policy(),
                "stacking": [i for i in self.stacking if any(w["id"] == i for w in windows)],
                "minimized": sorted(self.minimized), "above": sorted(self.above), "outputs": [PRIMARY],
                "layers": layers, "overview_open": self.overview, "overview_progress": 1 if self.overview else 0,
                "previews": previews, "x11_ready": self.ready, "x11_display": ":0", "locked": False,
                "workspaces": self.slots, "active_workspace": self.active,
                "multitasking": {"dynamic_workspaces": self.settings["dynamic-workspaces"] == "true",
                                 "num_workspaces": int(self.settings["num-workspaces"])},
                "modal_dim": {"enabled": self.dim_enabled(), "running": False,
                              "parents": [{"parent": 14, "dimmed": True}] if self.dialog_open else []}}

    def dim_enabled(self):
        return self.attach_modal == "true" or self.old == "ignores attach-modal-dialogs"

    def read_ppm(self, _path):
        """The framebuffer: the modal-parent fixture's body, dimmed as GNOME
        dims it, on black. `old` "draws no dim" only claims it in the state."""
        width, height = LAYER[2:]
        pixels = bytearray(width * height * 3)
        for window in self.windows:
            if window["id"] == 14:
                dim = self.dialog_open and self.dim_enabled() and self.old != "draws no dim"
                color = bytes(round(c * 88 / 127) if dim else c for c in wm.MODAL_PARENT_COLOR)
                x, y, w, h = window["rect"]
                for row in range(y, y + h):
                    pixels[(row * width + x) * 3:(row * width + x + w) * 3] = color * w
        return width, height, bytes(pixels)

    def window(self, ident):
        return next(w for w in self.windows if w["id"] == ident)

    def focus(self, ident):
        self.focused = ident
        if ident is not None:
            self.mru = [ident] + [i for i in self.mru if i != ident]

    def minimize(self, ident):
        self.minimized.add(ident)
        rest = [i for i in self.mru if i != ident and i not in self.minimized]
        self.focus(rest[0] if rest else None)

    def activate(self, ident):
        self.minimized.discard(ident)
        self.focus(ident)
        self.raise_window(ident)

    def area(self):
        return [0, 32, 1280, 768]

    def map(self, ident, **window):
        self.windows.append({"id": ident, "workspace": self.active, "x11_window_id": None, **window})
        self.focus(ident)
        self.raise_window(ident)

    def act(self, ident, row):
        window = self.window(ident)
        if row == "Hide":
            self.minimize(ident)
        elif row == "Maximize":
            window["restore"], window["rect"] = window["rect"], self.area()
        elif row == "Restore":
            window["rect"] = window.pop("restore")
        elif row == "Always on Top":
            self.above ^= {ident}
        elif row == "Close":
            self.windows.remove(window)
            self.mru.remove(ident)
            self.focus(self.mru[0])
            self.gtk_alive = False

    def menu_labels(self):
        ident = self.menu[0]
        maximized = "restore" in self.window(ident)
        return maximized, ROWS

    def menu_rects(self):
        maximized, labels = self.menu_labels()
        observed = menu_nodes(self.menu[1], self.menu[2], maximized=maximized, labels=labels)
        return {n["name"]: n["extents"] for n in observed["nodes"] if n["role"] == "button"}

    def open_menu(self, ident, x, y):
        if self.old != "no window menu":
            self.menu = (ident, x, y)

    # QMP input
    def click(self, x, y, button):
        self.motion(x, y)
        self.dwell = self.gesture_ends = None  # a real press cancels both
        if self.chooser_open:
            self.chooser_open = False
            top = DWELL_POPUP[1] + (DWELL_POPUP[3] - 4 * 36) // 2
            row = (y - top) // 36
            if base.inside((x, y), DWELL_POPUP) and 0 <= row < 4 and self.old != "ignores the chooser":
                self.click_type = ("primary", "double", "drag", "secondary")[row]
            return
        if self.chooser_nodes() and base.inside((x, y), DWELL_BUTTON):
            self.chooser_open = True
            return
        if self.menu:
            for name, (rx, ry, rw, rh) in self.menu_rects().items():
                if rx <= x < rx + rw and ry <= y < ry + rh:
                    ident = self.menu[0]
                    self.menu = None
                    if not (name == "Always on Top" and "restore" in self.window(ident)):
                        self.act(ident, name)
                    return
            self.menu = None
            return
        if self.overview:
            for preview in self.scene()["previews"]:
                px, py, pw, ph = preview["rect"]
                if px <= x < px + pw and py <= y < py + ph:
                    self.overview = False
                    self.activate(preview["id"])
                    return
            return
        for window in [self.window(i) for i in [self.window_at(x, y)] if i is not None]:
            wx, wy, ww, wh = window["rect"]
            if window["id"] not in self.minimized and wx <= x < wx + ww and wy <= y < wy + wh:
                if button == "right" and y < wy + 46 and window["app_id"].startswith("org.tuna.VmGates"):
                    self.open_menu(window["id"], x, y)
                elif button == "left":
                    self.button(button, True)
                    self.button(button, False)
                return

    def keys(self, *names):
        self.keys_sent.append(names)
        if names == ("meta_l",):
            self.overview = not self.overview
        elif names == ("esc",):
            self.menu = None
        elif names == ("meta_l", "h"):
            self.minimize(self.focused)
        elif names == ("alt", "tab"):
            candidates = [i for i in self.mru if i != self.focused]
            self.activate(candidates[0])
        elif names == ("meta_l", "shift", "end"):
            self.move_focused(self.slots[-1])
        elif names == ("meta_l", "shift", "home"):
            self.move_focused(self.slots[0])
        elif names in (("meta_l", "pgdn"), ("meta_l", "pgup")):
            self.switch(self.active + (1 if names[1] == "pgdn" else -1))
        elif names == ("meta_l", "home"):
            self.switch(self.slots[0])
        elif names == ("alt", "spc"):
            self.open_menu(self.focused, *self.pointer)
        elif names == ("x",):
            target = self.x_focus()
            for fixture in self.x11.values():
                if fixture["alive"] and fixture["xid"] == target:
                    fixture["keys"] += 1
        elif len(names) == 2 and names[0] == "meta_l":
            for name, value in self.keybindings.items():
                bound = f"'<Super>{names[1].upper()}'" in value
                if self.old == f"{name} acts unbound":
                    bound = names[1] == wm.WM_KEYS[name]
                if bound and self.old != f"ignores {name}":
                    self.window_key(name)

    def switch(self, workspace):
        self.active = workspace
        here = [w["id"] for w in self.windows if w["id"] not in self.minimized
                and (w["workspace"] == workspace or w.get("on_all_workspaces"))]
        self.focused = next((i for i in self.mru if i in here), None)

    def window_key(self, name):
        """keybindings.rs and Mutter: a workspace that does not exist is no
        target, and the window keys act on the focused window."""
        if name.startswith(("switch-to-workspace-", "move-to-workspace-")):
            slot = int(name.rsplit("-", 1)[1]) - 1
            if slot not in self.slots:
                return
            if name.startswith("switch"):
                self.switch(slot)
            elif self.focused is not None:
                moved = self.focused
                self.move_focused(slot)
                if self.old == "moves without following":
                    self.switch(self.slots[0])
                elif self.old == "switches without moving":
                    self.window(moved)["workspace"] = self.slots[0]
        elif name == "show-desktop":
            if self.active in self.desktop_shown:
                if self.old != "the desktop stays shown":
                    hidden = self.desktop_shown.pop(self.active)
                    self.minimized -= set(hidden)
                    self.switch(self.active)
                return
            hidden = [w["id"] for w in self.windows if w["workspace"] == self.active and w["id"] not in self.minimized]
            self.desktop_shown[self.active] = hidden
            self.minimized |= set(hidden)
            self.focused = None
        elif self.focused is not None:
            window = self.window(self.focused)
            if name == "toggle-above":
                self.above = self.above | {self.focused} if self.old == "above sticks" else self.above ^ {self.focused}
            else:
                window["on_all_workspaces"] = (self.old == "on all workspaces sticks"
                                               or not window.get("on_all_workspaces"))

    def apply_settings(self):
        """Mutter's workspace manager: fixed slots when dynamic is off (and
        shrinking moves windows to the new last), otherwise the occupied ones
        plus an empty one. `old` "ignores settings" never reads them."""
        if self.old == "ignores settings":
            return
        if self.settings["dynamic-workspaces"] == "false":
            count = int(self.settings["num-workspaces"])
            self.slots = list(range(count))
            for window in self.windows:
                window["workspace"] = min(window["workspace"], count - 1)
            self.active = min(self.active, count - 1)
        else:
            self.slots = list(range(len({w["workspace"] for w in self.windows}) + 1))

    def move_focused(self, workspace):
        self.window(self.focused)["workspace"] = workspace
        self.active = workspace

    # X server model
    def x_focus(self):
        if self.old == "pointer root":
            return 1
        for fixture in self.x11.values():
            if fixture["alive"] and fixture["ident"] == self.focused:
                return fixture["xid"]
        return 1

    def x11_read(self, role):
        fixture = self.x11[role]
        hidden = fixture["ident"] in self.minimized and self.old != "never iconic"
        return {"focus": self.x_focus(), "wm_state": "Iconic" if hidden else "Normal",
                "net_wm_state": ["_NET_WM_STATE_HIDDEN"] if hidden else [], "x_errors": 0}


class Agent:
    """The guest probe's actions on the simulated session."""
    def __init__(self, session):
        self.s, self.calls = session, []

    def run(self, action, *args, timeout=30):
        self.calls.append((action, args))
        s = self.s
        if action == "gates-start":
            if args[0] in s.started:
                return {"gates_error": "RuntimeError: fixture already exists"}
            s.started.add(args[0])
            app_id = f"org.tuna.VmGates.n{args[1]}.{args[0]}"
            if args[0] == "modal-parent":
                s.map(14, app_id=app_id, rect=list(s.fixture_rects["modal-parent"]))
                return {"fixture": {"app_id": app_id}, "window": wm.window_of(s.scene(), 14), "scene": s.scene()}
            if args[0] == "launched":
                s.map(16, app_id=app_id, rect=list(s.fixture_rects["launched"]))
                return {"fixture": {"app_id": app_id}, "window": wm.window_of(s.scene(), 16), "scene": s.scene()}
            s.gtk_alive = True
            if args[0] == "bystander":
                s.map(12, app_id=app_id, rect=[100, 100, 400, 300])
                return {"fixture": {"app_id": app_id}, "window": wm.window_of(s.scene(), 12), "scene": s.scene()}
            if s.start == "drawn":
                s.map(10, app_id=app_id, rect=[300, 200, 560, 360])
            else:
                s.map(10, app_id=app_id, rect=[240, 116, 800, 600], unbuffered=True)
            started = {"fixture": {"app_id": app_id}, "window": wm.window_of(s.scene(), 10), "scene": s.scene()}
            if s.start == "late buffer":
                s.window(10).update(rect=[360, 236, 560, 360], unbuffered=False)
            return started
        if action == "gates-state":
            s.advance()
            return {"fixtures": {"main": {"alive": s.gtk_alive}, "launched": dict(s.launched)}, "scene": s.scene()}
        if action == "gates-a11y":
            return {"nodes": s.chooser_nodes(), "scene": s.scene()}
        if action == "wm-dwell":
            if args[0] == "get":
                return dict(s.dwell_settings)
            s.advance()
            s.dwell_settings[args[1]] = args[2]
            return {args[1]: args[2]}
        if action == "wm-focus-policy":
            if args[0] == "get":
                return dict(s.focus_settings)
            s.focus_settings[args[1]] = args[2]
            return {args[1]: args[2]}
        if action == "wm-keybindings":
            if args[0] == "set":
                s.keybindings[args[1]] = "@as []" if args[2] == "[]" else args[2]
                return {args[1]: s.keybindings[args[1]]}
            return dict(s.keybindings)
        if action == "wm-multitasking":
            if args[0] == "get":
                return dict(s.settings)
            s.settings[args[1]] = args[2]
            s.apply_settings()
            return {args[1]: args[2]}
        if action == "wm-attach-modal":
            if args[0] == "set":
                s.attach_modal = args[1]
            return {"attach-modal-dialogs": s.attach_modal}
        if action == "wm-modal":
            s.dialog_open = not s.dialog_open
            if s.dialog_open:
                s.map(15, app_id="dialog", rect=[520, 356, 240, 120])
            else:
                s.windows = [w for w in s.windows if w["id"] != 15]
                s.mru.remove(15)
                s.focus(s.mru[0])
            return {"dialog_open": s.dialog_open}
        if action == "gates-stop":
            s.windows = [w for w in s.windows if w["id"] not in (10, 12, 14, 15, 16)]
            s.mru = [i for i in s.mru if i not in (10, 12, 14, 15, 16)]
            s.minimized -= {10, 12, 14, 15, 16}
            s.above -= {10, 12, 14, 15, 16}
            if s.focused not in s.mru:
                s.focused = s.mru[0]
            if "launched" in s.started:
                s.retired.append(s.launched)
                s.launched = {"presses": 0, "releases": 0, "last_button": 0}
            s.started, s.dialog_open, s.gtk_alive = set(), False, False
        if action == "wm-stop":
            gone = {f["ident"] for f in s.x11.values()}
            s.windows = [w for w in s.windows if w["id"] not in gone]
            s.mru, s.x11 = [i for i in s.mru if i not in gone], {}
            s.minimized -= gone
            if s.focused in gone:
                s.focused = s.mru[0]
        if action in ("gates-stop", "wm-stop"):
            return {"confirmed": True}
        if action == "wm-state":
            value = {"fixtures": {r: {k: f[k] for k in ("xid", "keys", "alive", "display")}
                                  for r, f in s.x11.items()},
                     "scene": s.scene(), "xwayland": list(s.xwayland), "xim": []}
            if len(args) == 2:
                if not s.x11.get(args[1], {}).get("alive"):
                    return {"gates_error": f"RuntimeError: the {args[1]} X11 fixture is not running"}
                value["x11"] = s.x11_read(args[1])
            return value
        if action == "wm-menu":
            if not s.menu:
                return {"nodes": []}
            maximized, labels = s.menu_labels()
            return menu_nodes(s.menu[1], s.menu[2], maximized=maximized, labels=labels)
        if action == "wm-x11-start":
            if not s.ready:
                return {"gates_error": "RuntimeError: the X server is gone"}
            if args[0] in s.x11:
                return {"gates_error": "RuntimeError: fixture already exists"}
            if not s.xwayland:
                s.xwayland = [s.next_pid]
                s.next_pid += 1
            ident, xid = s.next_id, 0x200001 + s.next_id
            s.next_id += 1
            s.x11[args[0]] = {"xid": xid, "ident": ident, "keys": 0, "alive": True, "display": ":0"}
            listed = xid + 1 if s.old == "another X11 window" and args[0] == "again" and "first" in s.x11 else xid
            s.map(ident, app_id="TunaVmWm", x11_window_id=listed, rect=[500, 300, 480, 300])
            return {"fixture": dict(s.x11[args[0]]), "window": dict(s.window(ident)), "scene": s.scene()}
        if action == "wm-x11-iconify":
            s.minimize(s.x11[args[0]]["ident"])
            return {"sent": True}
        if action == "wm-x11-kill-server":
            killed = s.xwayland[0]
            for fixture in s.x11.values():
                if fixture["alive"]:
                    fixture["alive"] = False
                    s.windows = [w for w in s.windows if w["id"] != fixture["ident"]]
                    s.mru.remove(fixture["ident"])
            s.focus(s.mru[0])
            if s.old == "no restart":
                s.xwayland, s.ready = [], False
            else:
                s.xwayland = [s.next_pid]
                s.next_pid += 1
            return {"killed": killed, "xim": []}
        raise AssertionError(f"unexpected guest action {action}")


class Qmp:
    def __init__(self, session):
        self.s = session

    def click(self, x, y, button="left"):
        self.s.click(x, y, button)

    def keys(self, *names):
        self.s.keys(*names)

    def frame(self, path):
        Path(path).touch()

    def cmd(self, command, **arguments):
        if command == "screendump":
            Path(arguments["filename"]).touch()
        if command == "input-send-event":
            axes = {e["data"]["axis"]: e["data"]["value"] for e in arguments["events"] if e["type"] == "abs"}
            for event in arguments["events"]:
                if event["type"] == "btn":
                    self.s.button(event["data"]["button"], event["data"]["down"])
                elif event["type"] == "key":
                    self.s.key(event["data"]["key"]["data"], event["data"]["down"])
            if axes:
                self.s.motion(round(axes["x"] * 1280 / 32767), round(axes["y"] * 800 / 32767))


class Clock:
    """Waits in simulated time: a failing gate times out at once."""
    def __init__(self):
        self.now = 1000.0

    def monotonic(self):
        return self.now

    def time(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


@contextlib.contextmanager
def simulated_time():
    clock = Clock()
    with mock.patch.object(base, "time", clock), mock.patch.object(wm, "time", clock):
        yield clock


class Run(unittest.TestCase):
    def run_gates(self, old=None):
        session = Session(old)
        records = {}
        with tempfile.TemporaryDirectory() as out, simulated_time():
            wm.run(Qmp(session), Agent(session), out, lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                   read_ppm=session.read_ppm)
            steps = json.loads(Path(out, "wm-gates", "steps.json").read_text())
        return records, session, steps

    def test_tuna_desktop_passes_every_gate_and_leaves_nothing_behind(self):
        records, session, steps = self.run_gates()
        self.assertEqual(set(records), set(wm.GATES))
        for name, (ok, detail) in records.items():
            self.assertTrue(ok, f"{name}: {detail}")
        self.assertEqual([w["id"] for w in session.windows if w["x11_window_id"] is None], [1, 2, 3])
        self.assertEqual(session.above, set())
        # The user's own Multitasking values return after the gate.
        self.assertEqual(session.settings, MULTITASKING_ORIGINAL)
        self.assertEqual(session.keybindings, KEYS_ORIGINAL)
        self.assertEqual(session.attach_modal, "false")
        self.assertEqual(session.dwell_settings, DWELL_ORIGINAL)
        # A primary, then the chosen secondary; the gesture clicked nothing.
        self.assertEqual(session.retired[0], {"presses": 2, "releases": 2, "last_button": 3})
        self.assertEqual(session.focus_settings, FOCUS_ORIGINAL)
        self.assertEqual((session.held, session.active), (set(), 0))
        self.assertTrue(steps)
        self.assertIn(("alt", "spc"), session.keys_sent)

    def test_each_old_behaviour_fails_its_own_gate(self):
        expected = {
            # X input focus left at PointerRoot (before G-X11-INPUT-FOCUS).
            # V-FOCUS-X11 checks the clicked window's X input focus too.
            "pointer root": {"V-X11-INPUT-FOCUS", "V-FOCUS-X11"},
            # WM_STATE never set (before #1078, G-X11-ICONIC).
            "never iconic": {"V-X11-ICONIC"},
            # Xwayland's loss is final (before G-X11-RESTART): no X11 window can
            # start afterwards.
            "no restart": {"V-X11-RESTART", "V-FOCUS-X11"},
            # Multitasking keys never reach the compositor (before #654).
            # V-WM-KEYS needs twelve workspaces to go to.
            "ignores settings": {"V-WORKSPACES-FIXED", "V-WM-KEYS"},
            # A bound chord does nothing, or one acts before it is bound.
            **{fault: {"V-WM-KEYS"} for name in KEYS_ORIGINAL
               for fault in (f"ignores {name}", f"{name} acts unbound")},
            # The move is only half made, or the second press undoes nothing.
            "moves without following": {"V-WM-KEYS"},
            "switches without moving": {"V-WM-KEYS"},
            "above sticks": {"V-WM-KEYS"},
            "on all workspaces sticks": {"V-WM-KEYS"},
            "the desktop stays shown": {"V-WM-KEYS"},
            # attach-modal-dialogs never reaches the compositor.
            "ignores attach-modal-dialogs": {"V-MODAL-DIM"},
            # The state says dimmed, the parent's pixels never change.
            "draws no dim": {"V-MODAL-DIM"},
            # Hover click's settings never reach the compositor.
            "ignores hover click": {"V-A11Y-DWELL"},
            # The dwell clicks without GNOME's pie timer.
            "no pie": {"V-A11Y-DWELL"},
            # A pointer left still clicks again.
            "dwells twice": {"V-A11Y-DWELL"},
            # Picking Secondary Click changes nothing.
            "ignores the chooser": {"V-A11Y-DWELL"},
            # The gesture is read under the ordinary cursor.
            "no crosshair": {"V-A11Y-DWELL"},
            # focus-mode never reaches the compositor.
            "ignores focus-mode": {"V-FOCUS-MODES"},
            # The policy is read, but the pointer moves no focus.
            "hover never focuses": {"V-FOCUS-MODES"},
            # Focus follows the pointer whatever focus-mode says.
            "hover focuses in click mode": {"V-FOCUS-MODES"},
            # Sloppy focus raises the window it enters, or lets go of it over
            # the desktop.
            "sloppy raises": {"V-FOCUS-MODES"},
            "sloppy drops focus": {"V-FOCUS-MODES"},
            # Auto-raise never comes, or does not wait for its delay.
            "never auto-raises": {"V-FOCUS-MODES"},
            "auto-raises at once": {"V-FOCUS-MODES"},
            # Mouse focus behaves as sloppy.
            "mouse keeps focus": {"V-FOCUS-MODES"},
            # Every click raises.
            "ignores raise-on-click": {"V-FOCUS-CLICK", "V-FOCUS-X11"},
            # The drag stays on Super, or answers to Super beside the new key.
            "ignores the modifier": {"V-FOCUS-CLICK", "V-FOCUS-X11"},
            "keeps Super": {"V-FOCUS-CLICK", "V-FOCUS-X11"},
            # The same on XWayland windows alone.
            "X11 ignores raise-on-click": {"V-FOCUS-X11"},
            "X11 ignores the modifier": {"V-FOCUS-X11"},
            # The right button keeps the menu, always resizes, does both, or
            # moves the window instead of its corner.
            "ignores resize-with-right-button": {"V-FOCUS-X11"},
            "always resizes with the right button": {"V-FOCUS-X11"},
            "resizes under the menu": {"V-FOCUS-X11"},
            "resizes by moving": {"V-FOCUS-X11"},
            # The window judged is not the fixture's.
            "another X11 window": {"V-FOCUS-X11"},
            # No window menu: V-X11-ICONIC's Hide step and V-FOCUS-X11's
            # right button use it too.
            "no window menu": {"V-WINDOW-MENU", "V-X11-ICONIC", "V-FOCUS-X11"},
        }
        for old, failing in expected.items():
            with self.subTest(old):
                records, session, _ = self.run_gates(old)
                self.assertEqual(set(records), set(wm.GATES))
                self.assertEqual(session.attach_modal, "false")
                self.assertEqual(session.dwell_settings, DWELL_ORIGINAL)
                self.assertEqual(session.focus_settings, FOCUS_ORIGINAL)
                self.assertEqual((session.settings, session.keybindings), (MULTITASKING_ORIGINAL, KEYS_ORIGINAL))
                self.assertEqual((session.held, session.active, session.menu), (set(), 0, None))
                self.assertEqual({name for name, (ok, _) in records.items() if not ok}, failing, records)

    def run_with_start(self, start):
        session = Session()
        session.start = start
        records = {}
        with tempfile.TemporaryDirectory() as out, simulated_time():
            wm.run(Qmp(session), Agent(session), out, lambda n, ok, d: records.__setitem__(n, (ok, d)), read_ppm=session.read_ppm)
        return records

    def test_the_window_menu_baseline_is_the_drawn_window(self):
        """Run 46216730804: gates-start listed the fixture at the compositor's
        provisional [240, 116, 800, 600] before its first buffer; it was
        drawn only at its own size, where Restore then put it back."""
        records = self.run_with_start("late buffer")
        self.assertTrue(records["V-WINDOW-MENU"][0], records["V-WINDOW-MENU"])
        self.assertIn("[360, 236, 560, 360]", records["V-WINDOW-MENU"][1])
        never = self.run_with_start("never drawn")
        self.assertFalse(never["V-WINDOW-MENU"][0])
        self.assertIn("first buffer", never["V-WINDOW-MENU"][1])

    def test_a_standing_critical_banner_leaves_the_window_menu_gate_alone(self):
        """Run 46218930518: a critical banner that never times out shows its
        own Close in the shell's tree for every window-menu observation."""
        session = Session()
        agent = Agent(session)
        original = agent.run

        def run(action, *args, timeout=30):
            value = original(action, *args, timeout=timeout)
            if action == "wm-menu":
                value = {"nodes": value["nodes"] + [BANNER_CLOSE]}
            return value
        agent.run = run
        records = {}
        with tempfile.TemporaryDirectory() as out, simulated_time():
            wm.run(Qmp(session), agent, out, lambda n, ok, d: records.__setitem__(n, (ok, d)), read_ppm=session.read_ppm)
        for name, (ok, detail) in records.items():
            self.assertTrue(ok, f"{name}: {detail}")

    def test_an_image_without_the_key_fails_the_modal_dim_gate(self):
        session = Session()
        agent = Agent(session)
        original = agent.run

        def run(action, *args, timeout=30):
            if action == "wm-attach-modal":
                return {"gates_error": "CalledProcessError: gsettings get returned 1"}
            return original(action, *args, timeout=timeout)
        agent.run = run
        records = {}
        with tempfile.TemporaryDirectory() as out, simulated_time():
            wm.run(Qmp(session), agent, out, lambda n, ok, d: records.__setitem__(n, (ok, d)),
                   read_ppm=session.read_ppm)
        self.assertEqual({name for name, (ok, _) in records.items() if not ok}, {"V-MODAL-DIM"})
        self.assertIn("gsettings", records["V-MODAL-DIM"][1])

    def test_hover_click_goes_off_first_and_every_value_is_tried_on_restore(self):
        """One value that cannot be put back fails the gate without keeping
        the others from being restored."""
        session = Session()
        agent = Agent(session)
        original = agent.run

        def run(action, *args, timeout=30):
            if action == "wm-dwell" and args[1:] == ("dwell-mode", "gesture") and "restoring" in seen:
                return {"gates_error": "CalledProcessError: gsettings set returned 1"}
            if action == "wm-dwell" and args[1:] == ("dwell-click-enabled", "false"):
                seen.append("restoring")
            if action == "wm-dwell" and args[0] == "set" and "restoring" in seen:
                restored.append(args[1])
            return original(action, *args, timeout=timeout)
        seen, restored, records = [], [], {}
        agent.run = run
        with tempfile.TemporaryDirectory() as out, simulated_time():
            wm.run(Qmp(session), agent, out, lambda n, ok, d: records.__setitem__(n, (ok, d)),
                   read_ppm=session.read_ppm)
            evidence = json.loads(Path(out, "wm-gates", "a11y-dwell.json").read_text())
        self.assertEqual({name for name, (ok, _) in records.items() if not ok}, {"V-A11Y-DWELL"})
        self.assertIn("dwell-mode", records["V-A11Y-DWELL"][1])
        self.assertEqual(restored[0], "dwell-click-enabled")
        self.assertEqual(session.dwell_settings, {**DWELL_ORIGINAL, "dwell-mode": "gesture"})
        self.assertEqual(evidence["original"], DWELL_ORIGINAL)

    def run_with(self, session, answer=lambda action, args: None):
        """A run in which `answer` may replace a guest action's reply."""
        agent = Agent(session)
        original = agent.run
        agent.run = lambda action, *args, timeout=30: (answer(action, args) or original(action, *args, timeout=timeout))
        records, saved = {}, {}
        with tempfile.TemporaryDirectory() as out, simulated_time():
            wm.run(Qmp(session), agent, out, lambda n, ok, d: records.__setitem__(n, (ok, d)),
                   read_ppm=session.read_ppm)
            for name in ("wm-keys.json", "focus-modes.json", "focus-click.json", "focus-x11.json"):
                saved[name] = json.loads(Path(out, "wm-gates", name).read_text())
        return records, saved

    def test_every_focus_value_is_tried_on_restore(self):
        """One value that cannot be put back fails the gate without keeping
        the others from being restored, whether the write fails or is lost."""
        for reply in ({"gates_error": "CalledProcessError: gsettings set returned 1"}, {"auto-raise-delay": "700"}):
            with self.subTest(reply):
                session = Session()
                records, saved = self.run_with(session, lambda action, args, reply=reply: reply if (
                    action == "wm-focus-policy" and args == ("set", "auto-raise-delay", "700")) else None)
                self.assertEqual({n for n, (ok, _) in records.items() if not ok}, {"V-FOCUS-MODES"})
                self.assertIn("auto-raise-delay", records["V-FOCUS-MODES"][1])
                self.assertEqual({k for k, v in session.focus_settings.items() if v != FOCUS_ORIGINAL[k]},
                                 {"auto-raise-delay"})
                self.assertEqual(saved["focus-modes.json"]["original"], FOCUS_ORIGINAL)
                self.assertTrue(saved["focus-modes.json"]["not_restored"])

    def test_every_window_key_and_workspace_value_is_tried_on_restore(self):
        """A value that cannot be put back, its write refused or lost, fails
        V-WM-KEYS alone and keeps no other from being restored."""
        refused = {"gates_error": "CalledProcessError: gsettings set returned 1"}
        for action, name, value in (("wm-keybindings", "show-desktop", "['<Super>d']"),
                                    ("wm-keybindings", "switch-to-workspace-3", "@as []"),
                                    ("wm-multitasking", "num-workspaces", "4")):
            for reply in (refused, {name: value}):
                with self.subTest(name=name, reply=reply):
                    session, stopped = Session(), []

                    def answer(called, args, action=action, name=name, value=value, reply=reply, stopped=stopped):
                        # From V-WM-KEYS on: V-WORKSPACES-FIXED restores too.
                        stopped.extend([called] if called == "wm-keybindings" else [])
                        return reply if stopped and called == action and args == ("set", name, value) else None
                    records, saved = self.run_with(session, answer)
                    self.assertEqual({n for n, (ok, _) in records.items() if not ok}, {"V-WM-KEYS"}, records)
                    self.assertIn(name, records["V-WM-KEYS"][1])
                    now, original = {**session.keybindings, **session.settings}, {**KEYS_ORIGINAL, **MULTITASKING_ORIGINAL}
                    self.assertEqual({k for k in original if now[k] != original[k]}, {name})
                    self.assertEqual(saved["wm-keys.json"]["original"],
                                     {"keybindings": KEYS_ORIGINAL, "multitasking": MULTITASKING_ORIGINAL})
                    self.assertTrue(saved["wm-keys.json"]["not_restored"])

    def test_the_focus_windows_need_no_drag_when_they_are_already_apart(self):
        session = Session()
        session.fixture_rects["launched"] = [500, 300, 640, 420]
        records, saved = self.run_with(session)
        self.assertTrue(all(ok for ok, _ in records.values()), records)
        self.assertNotIn("arranged", saved["focus-modes.json"])
        # Side by side, they are dragged to overlap.
        session = Session()
        session.fixture_rects.update({"modal-parent": [0, 32, 640, 420], "launched": [640, 32, 640, 420]})
        records, saved = self.run_with(session)
        self.assertTrue(all(ok for ok, _ in records.values()), records)
        self.assertEqual(saved["focus-modes.json"]["arranged"]["rect"], [160, 112, 640, 420])

    def test_a_failed_drag_leaves_nothing_held(self):
        for button, failing in (("left", {"V-FOCUS-CLICK", "V-FOCUS-X11"}), ("right", {"V-FOCUS-X11"})):
            with self.subTest(button):
                session = Session()
                qmp = Qmp(session)
                original = qmp.cmd

                def cmd(command, session=session, original=original, button=button, **arguments):
                    if {"alt", button} <= session.held and any(
                            e["type"] == "abs" for e in arguments.get("events", ())):
                        raise RuntimeError("the QMP socket stalled")
                    return original(command, **arguments)
                qmp.cmd = cmd
                records = {}
                with tempfile.TemporaryDirectory() as out, simulated_time():
                    wm.run(qmp, Agent(session), out, lambda n, ok, d, records=records: records.__setitem__(n, (ok, d)),
                           read_ppm=session.read_ppm)
                self.assertEqual({n for n, (ok, _) in records.items() if not ok}, failing)
                for name in failing:
                    self.assertIn("stalled", records[name][1])
                self.assertEqual(session.held, set())
                self.assertEqual(session.focus_settings, FOCUS_ORIGINAL)

    def test_the_x11_focus_gate_starts_its_own_windows(self):
        """V-X11-RESTART failing with both roles' clients left behind costs
        V-FOCUS-X11 nothing; clients that will not go fail it alone."""
        def lost_kill(action, _args):
            return {"gates_error": "RuntimeError: no Xwayland"} if action == "wm-x11-kill-server" else None
        records, saved = self.run_with(Session(), lost_kill)
        self.assertEqual({n for n, (ok, _) in records.items() if not ok}, {"V-X11-RESTART"}, records)
        evidence = saved["focus-x11.json"]
        self.assertEqual(sorted(f["role"] for f in evidence["fixtures"].values()), ["again", "first"])
        self.assertEqual(evidence["original"], FOCUS_ORIGINAL)
        grown = evidence["steps"]["resized"]
        self.assertEqual(grown["after"][:2], grown["before"][:2])
        self.assertTrue(grown["after"][2] > grown["before"][2] and grown["after"][3] > grown["before"][3])

        stops = []

        def first_stop_unconfirmed(action, _args):
            stops.extend([action] if action == "wm-stop" else [])
            return {"confirmed": False} if action == "wm-stop" and len(stops) == 1 else None
        records, _ = self.run_with(Session(), first_stop_unconfirmed)
        self.assertEqual({n for n, (ok, _) in records.items() if not ok}, {"V-FOCUS-X11"}, records)
        self.assertIn("not retired", records["V-FOCUS-X11"][1])

    def test_unconfirmed_cleanup_raises_after_recording(self):
        session = Session()
        agent = Agent(session)
        original = agent.run

        def run(action, *args, timeout=30):
            if action == "wm-stop":
                return {"gates_error": "RuntimeError: X11 fixture windows remain"}
            return original(action, *args, timeout=timeout)
        agent.run = run
        records = {}
        with tempfile.TemporaryDirectory() as out, simulated_time():
            with self.assertRaises(RuntimeError) as raised:
                wm.run(Qmp(session), agent, out, lambda n, ok, d: records.__setitem__(n, (ok, d)), read_ppm=session.read_ppm)
        self.assertIn("windows remain", str(raised.exception))
        self.assertEqual(set(records), set(wm.GATES))
        self.assertEqual(agent.calls[-1][0], "gates-stop")


class ModalProbe(unittest.TestCase):
    """The guest probe's two V-MODAL-DIM actions."""
    KEY = "0123456789abcdef"

    def setUp(self):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_wm_gates_guest", str(GUEST))
        self.guest = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.guest)

    def test_only_attach_modal_dialogs_true_or_false_is_written(self):
        base = mock.Mock()
        base.call_user.return_value = "true"
        self.assertEqual(self.guest.attach_modal(base, "get"), {"attach-modal-dialogs": "true"})
        base.call_user.assert_called_once_with("gsettings", "get", "org.gnome.mutter", "attach-modal-dialogs")
        self.guest.attach_modal(base, "set", "false")
        base.call_user.assert_any_call("gsettings", "set", "org.gnome.mutter", "attach-modal-dialogs", "false")
        base.reset_mock()
        for args in (("set",), ("set", "1"), ("set", "true\n"), ("set", "edge-tiling", "false"),
                     ("set", "attach-modal-dialogs", "true"), ("get", "edge-tiling"), ("reset",)):
            with self.subTest(args), self.assertRaises(ValueError):
                self.guest.attach_modal(base, *args)
        base.call_user.assert_not_called()
        # V-WORKSPACES-FIXED restores every key its own table lists.
        with self.assertRaises(ValueError):
            self.guest.multitasking(base, "set", "attach-modal-dialogs", "false")
        self.assertNotIn("attach-modal-dialogs", self.guest.MULTITASKING)

    def test_only_the_live_modal_parent_is_signalled(self):
        base = mock.Mock()
        base.wait_for.side_effect = lambda predicate, _timeout, _message: predicate()
        closed = {"pid": 77, "alive": True, "dialog_open": False}
        base.fixtures.side_effect = [{"modal-parent": closed}, {"modal-parent": {**closed, "dialog_open": True}}]
        with mock.patch.object(self.guest.os, "kill") as kill:
            self.assertEqual(self.guest.modal(base, self.KEY), {"dialog_open": True})
            kill.assert_called_once_with(77, self.guest.signal.SIGUSR1)
            kill.reset_mock()
            for running in ({}, {"main": closed}, {"modal-parent": {**closed, "alive": False}}):
                base.fixtures.side_effect = [running]
                with self.subTest(running), self.assertRaises(RuntimeError):
                    self.guest.modal(base, self.KEY)
            kill.assert_not_called()


class DwellProbe(unittest.TestCase):
    """The guest probe's V-A11Y-DWELL action, and the gate's own checks."""
    SCHEMA = "org.gnome.desktop.a11y.mouse"

    def setUp(self):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_wm_gates_guest", str(GUEST))
        self.guest = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.guest)

    def test_only_the_four_hover_click_keys_are_written(self):
        base = mock.Mock()
        base.call_user.return_value = "true"
        for name, value in (("dwell-click-enabled", "true"), ("dwell-click-enabled", "false"),
                            ("dwell-mode", "window"), ("dwell-mode", "gesture"), ("dwell-time", "2.0"),
                            ("dwell-time", "60.0"), ("dwell-threshold", "10")):
            with self.subTest(name=name, value=value):
                self.guest.dwell(base, "set", name, value)
                base.call_user.assert_any_call("gsettings", "set", self.SCHEMA, name, value)
        base.reset_mock()
        for args in (("set",), ("set", "dwell-time"), ("reset",), ("get", "dwell-time"),
                     ("set", "secondary-click-enabled", "true"), ("set", "num-workspaces", "4"),
                     ("set", "dwell-click-enabled", "1"), ("set", "dwell-click-enabled", "true\n"),
                     ("set", "dwell-mode", "'window'"), ("set", "dwell-mode", "none"),
                     ("set", "dwell-time", "2"), ("set", "dwell-time", "-1.0"), ("set", "dwell-time", "1e3"),
                     ("set", "dwell-time", "nan"), ("set", "dwell-time", "6000.0"),
                     ("set", "dwell-threshold", "-1"), ("set", "dwell-threshold", "10.5"),
                     ("set", "dwell-threshold", "1000")):
            with self.subTest(args), self.assertRaises(ValueError):
                self.guest.dwell(base, *args)
        base.call_user.assert_not_called()

    def test_what_get_returns_can_be_set_again(self):
        printed = {"dwell-click-enabled": "false", "dwell-mode": "'window'", "dwell-time": "0.80000000000000004",
                   "dwell-threshold": "int32 10"}
        base = mock.Mock()
        base.call_user.side_effect = lambda *command: printed[command[3]]
        values = self.guest.dwell(base, "get")
        self.assertEqual(values, {"dwell-click-enabled": "false", "dwell-mode": "window",
                                  "dwell-time": "0.80000000000000004", "dwell-threshold": "10"})
        for name, value in values.items():
            self.assertEqual(self.guest.dwell(base, "set", name, value), {name: value})

    def test_the_multitasking_table_is_its_own_three_keys(self):
        self.assertEqual(set(self.guest.MULTITASKING),
                         {"num-workspaces", "dynamic-workspaces", "workspaces-only-on-primary"})
        with self.assertRaises(ValueError):
            self.guest.multitasking(mock.Mock(), "set", "dwell-mode", "window")

    def test_app_switching_and_edge_tiling_are_read_from_dconf_and_put_back(self):
        base = mock.Mock()
        base.call_user.side_effect = lambda *command: {"/org/gnome/mutter/edge-tiling": "false"}.get(command[-1], "")
        stored = self.guest.apps_edges(base, "get")
        self.assertEqual(stored, {"edge-tiling": "false", "current-workspace-only": ""})
        base.call_user.assert_any_call("dconf", "read", "/org/gnome/shell/app-switcher/current-workspace-only")
        for name, value in stored.items():
            self.guest.apps_edges(base, "set", name, value)
        base.call_user.assert_any_call("gsettings", "set", "org.gnome.mutter", "edge-tiling", "false")
        base.call_user.assert_any_call("gsettings", "reset", "org.gnome.shell.app-switcher", "current-workspace-only")
        base.reset_mock()
        for args in (("set", "dynamic-workspaces", "true"), ("set", "edge-tiling", "1"), ("set", "edge-tiling"),
                     ("reset",)):
            with self.subTest(args), self.assertRaises(ValueError):
                self.guest.apps_edges(base, *args)
        base.call_user.assert_not_called()
        for key in ("tile_preview", "interactive_move_window"):
            self.assertIn(key, self.guest.SCENE_KEYS)

    def test_the_multitasking_observation_is_the_boot_and_what_the_compositor_applies(self):
        with tempfile.TemporaryDirectory() as temp:
            state = Path(temp, "state.json")
            state.write_text(json.dumps({"workspaces": [0, 1], "multitasking": {"num_workspaces": 4},
                                         "workspace_slide": {"in_flight": None}, "clipboard": "private"}))
            observed = self.guest.multitasking(mock.Mock(SCENE=state), "observe")
        self.assertRegex(observed["boot_id"], r"[0-9a-f-]{36}")
        self.assertEqual(observed["scene"]["multitasking"], {"num_workspaces": 4})
        self.assertEqual(observed["scene"]["workspace_slide"], {"in_flight": None})
        self.assertNotIn("clipboard", observed["scene"])

    def test_settings_opens_on_its_multitasking_panel_only(self):
        key = "ab" * 8
        base = mock.Mock(SELF="/probe")
        base.start_settings.return_value = {"pid": 9}
        base.settings_pid.return_value = 9
        base.call_user.return_value = '{"nodes": []}'
        base.owned_processes.return_value = [9]
        base.terminate.return_value = [9]
        self.assertEqual(self.guest.settings(base, "open", key), {"pid": 9})
        base.start_settings.assert_called_once_with(key, "multitasking")
        self.assertEqual(self.guest.settings(base, "tree", key), {"nodes": []})
        base.call_user.assert_called_once_with(sys.executable, "/probe", "--a11y-dump-all", "9", timeout=40)
        self.assertEqual(self.guest.settings(base, "close", key), {"closed": [9]})
        with self.assertRaises(ValueError):
            self.guest.settings(base, "sound", key)

    def test_settings_opens_applications_panel_and_rejects_unknown_panels(self):
        key = "ab" * 8
        base = mock.Mock(SELF="/probe")
        base.start_settings.return_value = {"pid": 11}
        self.assertEqual(self.guest.settings(base, "open", key, "applications"), {"pid": 11})
        base.start_settings.assert_called_once_with(key, "applications")
        for args in (("open", key, "sound"), ("open", key, "applications;id"),
                     ("tree", key, "applications"), ("close", key, "applications"),
                     ("tree", key, "multitasking"), ("close", key, "multitasking")):
            with self.subTest(args), self.assertRaises(ValueError):
                self.guest.settings(base, *args)

    def test_the_scene_and_the_fixture_carry_what_the_gate_reads(self):
        for key in ("input_aids", "cursor", "pointer_position"):
            self.assertIn(key, self.guest.SCENE_KEYS)
        source = (GUEST.parent / "tuna-vm-desktop-gates").read_text()
        self.assertIn('"presses": 0, "releases": 0, "last_button": 0,', source)
        self.assertIn('state["last_button"] = gesture.get_current_button()', source)

    def test_the_pie_is_one_layer_centred_on_the_pointer(self):
        def scene(*rects, pointer=(640, 400)):
            return {"pointer_position": pointer, "layers": [BAR] + [{"namespace": wm.PIE_NAMESPACE, "rect": list(r)}
                                                                    for r in rects]}
        self.assertEqual(wm.pie_problems(scene((580, 340, 120, 120))), [])
        self.assertEqual(wm.pie_problems(scene((591, 340, 120, 120))), [])
        self.assertTrue(wm.pie_problems(scene((592, 340, 120, 120))))
        self.assertTrue(wm.pie_problems(scene()))
        self.assertTrue(wm.pie_problems(scene((580, 340, 120, 120), (580, 340, 120, 120))))
        self.assertTrue(wm.pie_problems(scene((580, 340, 120, 120), pointer=None)))

    def test_a_row_is_placed_by_the_popup_the_compositor_mapped(self):
        nodes = [{"role": "button", "name": label, "extents": [30, 40 + 36 * i, 160, 36]}
                 for i, label in enumerate(CLICK_TYPES)]
        rows = wm.chooser_rows(nodes)
        self.assertEqual(wm.chooser_point(rows, DWELL_POPUP, "Single Click"), (1020, 64))
        self.assertEqual(wm.chooser_point(rows, DWELL_POPUP, "Secondary Click"), (1020, 172))
        self.assertIsNone(wm.chooser_rows(nodes[1:]))
        self.assertIsNone(wm.chooser_rows(nodes + nodes[:1]))
        self.assertIsNone(wm.chooser_rows(nodes[:3] + [{**nodes[3], "extents": [0, 0, 0, 0]}]))
        with self.assertRaises(base.GateError):
            wm.chooser_point(rows, [930, 36, 180, 60], "Secondary Click")


class KeybindingProbe(unittest.TestCase):
    """The guest probe's window-key action."""
    SCHEMA = "org.gnome.desktop.wm.keybindings"

    def setUp(self):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_wm_gates_guest", str(GUEST))
        self.guest = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.guest)

    def test_only_the_gates_keys_take_only_accelerator_lists(self):
        base = mock.Mock()
        base.call_user.return_value = "['<Super>F3']"
        self.assertEqual(set(self.guest.KEYBINDINGS), set(wm.WM_KEYS))
        for name in wm.WM_KEYS:
            self.assertEqual(self.guest.keybindings(base, "set", name, "['<Super>F3']"), {name: "['<Super>F3']"})
            base.call_user.assert_any_call("gsettings", "set", self.SCHEMA, name, "['<Super>F3']")
        base.reset_mock()
        for args in (("set",), ("set", "show-desktop"), ("reset",), ("reset", "show-desktop"), ("get", "show-desktop"),
                     ("set", "show-desktop", "[]", "[]"), ("set", "switch-to-workspace-4", "[]"),
                     ("set", "close", "[]"), ("set", "num-workspaces", "4"), ("set", "panel-run-dialog", "[]"),
                     *(("set", "show-desktop", value) for value in (
                         "", "<Super>d", "'<Super>d'", "['<Super>d'", "['<Super>d',]", "['<Super>d' '<Super>e']",
                         "['<Super>d']\n", "[<Super>d]", "[1]", "@as", "@as ['<Super>d']", "@ai []", "[[]]",
                         "['<Super']", "['Super>d']", "['<Super>d; id']", "['$(id)']", '["<Super>d"]',
                         "['<Super>d\\'']"))):
            with self.subTest(args), self.assertRaises(ValueError):
                self.guest.keybindings(base, *args)
        base.call_user.assert_not_called()

    def test_what_get_returns_can_be_set_again(self):
        printed = dict(KEYS_ORIGINAL)
        base = mock.Mock()
        base.call_user.side_effect = lambda *command: printed[command[3]]
        for stored in ("@as []", "['<Super>d']", "['<Super>d', '<Shift><Control><Alt>Page_Down']", "['']",
                       "['disabled']", "['<Super>Above_Tab', 'XF86Display']"):
            printed["toggle-above"] = stored
            with self.subTest(stored):
                values = self.guest.keybindings(base, "get")
                self.assertEqual(values, printed, "exactly as gsettings prints them")
                for name, value in values.items():
                    self.assertEqual(self.guest.keybindings(base, "set", name, value), {name: value})
        # A value `set` would refuse is refused before the gate changes any.
        printed["toggle-above"] = "['<Super> d']"
        with self.assertRaises(ValueError):
            self.guest.keybindings(base, "get")


class FocusProbe(unittest.TestCase):
    """The guest probe's focus-policy action, and the gates' own geometry."""
    SCHEMA = "org.gnome.desktop.wm.preferences"

    def setUp(self):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_wm_gates_guest", str(GUEST))
        self.guest = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.guest)

    def test_only_the_six_focus_policy_keys_are_written(self):
        base = mock.Mock()
        base.call_user.side_effect = lambda *command: {"focus-mode": "'mouse'"}.get(command[3], "true")
        self.assertEqual(self.guest.focus_policy(base, "set", "focus-mode", "mouse"), {"focus-mode": "mouse"})
        base.call_user.assert_any_call("gsettings", "set", self.SCHEMA, "focus-mode", "mouse")
        for name in ("auto-raise", "resize-with-right-button"):
            self.assertEqual(self.guest.focus_policy(base, "set", name, "true"), {name: "true"})
            base.call_user.assert_any_call("gsettings", "set", self.SCHEMA, name, "true")
        base.reset_mock()
        for args in (("set",), ("set", "focus-mode"), ("reset",), ("get", "focus-mode"), ("get", "num-workspaces"),
                     ("set", "focus-mode", "click", "mouse"),
                     ("set", "focus-new-windows", "strict"), ("set", "num-workspaces", "4"),
                     ("set", "resize-with-right-button", "1"), ("set", "resize-with-right-button", "True"),
                     ("set", "resize-with-right-button", "true\n"), ("set", "resize-with-right-button", ""),
                     ("set", "button-layout", ":close"),
                     ("set", "focus-mode", "'click'"), ("set", "focus-mode", "Click"), ("set", "focus-mode", "click\n"),
                     ("set", "focus-mode", ""), ("set", "auto-raise", "1"), ("set", "raise-on-click", "True"),
                     ("set", "auto-raise-delay", "-1"), ("set", "auto-raise-delay", "10001"),
                     ("set", "auto-raise-delay", "0600"), ("set", "auto-raise-delay", "6e2"),
                     ("set", "mouse-button-modifier", "<Bogus>"), ("set", "mouse-button-modifier", "<Alt"),
                     ("set", "mouse-button-modifier", "Alt"), ("set", "mouse-button-modifier", "<Alt>a"),
                     ("set", "mouse-button-modifier", "'<Alt>'"), ("set", "mouse-button-modifier", "<Alt> ")):
            with self.subTest(args), self.assertRaises(ValueError):
                self.guest.focus_policy(base, *args)
        base.call_user.assert_not_called()

    def test_what_get_returns_can_be_set_again(self):
        printed = {"focus-mode": "'sloppy'", "auto-raise": "false", "auto-raise-delay": "500",
                   "raise-on-click": "true", "mouse-button-modifier": "'<Super>'",
                   "resize-with-right-button": "false"}
        base = mock.Mock()
        base.call_user.side_effect = lambda *command: printed[command[3]]
        for stored, value in (("'<Super>'", "<Super>"), ("''", ""), ("'disabled'", "disabled"),
                              ("'<Primary><Mod1>'", "<Primary><Mod1>")):
            printed["mouse-button-modifier"] = stored
            values = self.guest.focus_policy(base, "get")
            self.assertEqual(values, {"focus-mode": "sloppy", "auto-raise": "false", "auto-raise-delay": "500",
                                      "raise-on-click": "true", "mouse-button-modifier": value,
                                      "resize-with-right-button": "false"})
            for name, wanted in values.items():
                self.assertEqual(self.guest.focus_policy(base, "set", name, wanted), {name: wanted})
        # A value `set` would refuse is refused before the gate changes any.
        for stored in ("'<Super>a'", "'a <Super>'"):
            printed["mouse-button-modifier"] = stored
            with self.subTest(stored), self.assertRaises(ValueError):
                self.guest.focus_policy(base, "get")

    def test_the_scene_carries_the_focus_policy(self):
        for key in ("focus_policy", "stacking", "layers", "minimized", "active_workspace"):
            self.assertIn(key, self.guest.SCENE_KEYS)
        self.assertEqual(set(self.guest.FOCUS_POLICY), set(wm.FOCUS_BASELINE))
        self.assertEqual(set(wm.FOCUS_FIELDS), set(wm.FOCUS_BASELINE))

    def test_the_persistence_observation_is_the_boot_the_settings_and_the_policy(self):
        base = mock.Mock()
        base.call_user.side_effect = lambda *command: {"focus-mode": "'sloppy'", "auto-raise-delay": "700",
                                                       "mouse-button-modifier": "'<Alt>'"}.get(command[3], "true")
        base.SCENE.read_text.return_value = json.dumps({"focus_policy": {"focus_mode": "sloppy"}, "windows": []})
        with mock.patch.object(self.guest.pathlib, "Path") as path:
            path.return_value.read_text.return_value = "boot-1\n"
            seen = self.guest.focus_observe(base)
            path.assert_called_once_with("/proc/sys/kernel/random/boot_id")
        self.assertEqual(seen, {"boot_id": "boot-1", "focus_policy": {"focus_mode": "sloppy"}, "settings": {
            "focus-mode": "sloppy", "auto-raise": "true", "auto-raise-delay": "700", "raise-on-click": "true",
            "mouse-button-modifier": "<Alt>", "resize-with-right-button": "true"}})
        self.assertEqual({call.args[1] for call in base.call_user.call_args_list}, {"get"}, "read-only")

    def scene(self, top):
        return {"windows": [{"id": 1, "workspace": 1, "rect": [320, 206, 640, 420]},
                            {"id": 2, "workspace": 1, "rect": top},
                            {"id": 3, "workspace": 0, "rect": [0, 32, 1280, 768]}],
                "minimized": [], "active_workspace": 1, "stacking": [1, 2, 3], "layers": [BAR], "outputs": [PRIMARY]}

    def test_points_come_from_the_live_stacking(self):
        self.assertIsNone(wm.own_point(self.scene([320, 206, 640, 420]), 1))
        scene = self.scene([480, 286, 640, 420])
        x, y = wm.own_point(scene, 1)
        self.assertTrue(base.inside((x, y), [320, 206, 640, 420]) and not base.inside((x, y), [480, 286, 640, 420]))
        # Another workspace's maximized window covers nothing here.
        desktop = wm.desktop_point(scene, (x, y))
        self.assertFalse(any(base.inside(desktop, w["rect"]) for w in scene["windows"][:2]))
        self.assertTrue(base.inside(desktop, [0, 32, 1280, 768]))
        self.assertGreater(abs(desktop[0] - x) + abs(desktop[1] - y), wm.STICKY_DISTANCE)
        scene["windows"][2]["workspace"] = 1
        with self.assertRaises(base.GateError):
            wm.desktop_point(scene, (x, y))

    def test_a_drag_goes_where_the_work_area_has_room(self):
        area = [0, 32, 1280, 768]
        self.assertEqual(wm.toward_room([320, 206, 640, 420], area, (160, 80)), (160, 80))
        self.assertEqual(wm.toward_room([480, 286, 640, 420], area, (80, 50)), (-80, -50))
        self.assertTrue(wm.moved([400, 256, 640, 420], [320, 206, 640, 420], (80, 50)))
        self.assertTrue(wm.moved([398, 257, 640, 420], [320, 206, 640, 420], (80, 50)))
        self.assertFalse(wm.moved([397, 256, 640, 420], [320, 206, 640, 420], (80, 50)))
        self.assertFalse(wm.moved([400, 256, 641, 420], [320, 206, 640, 420], (80, 50)))

    def test_a_corner_drag_grows_the_window_and_leaves_the_other_corner(self):
        before = [320, 206, 480, 300]
        self.assertTrue(wm.grown([320, 206, 560, 350], before, (80, 50)))
        self.assertTrue(wm.grown([321, 205, 558, 352], before, (80, 50)))
        for rect in (before, [400, 256, 480, 300], [317, 206, 560, 350], [320, 206, 557, 350], [320, 206, 400, 250]):
            self.assertFalse(wm.grown(rect, before, (80, 50)), rect)
        scene = self.scene([480, 286, 640, 420])
        x, y = wm.own_point(scene, 2, "br")
        self.assertTrue(480 + 2 * 640 / 3 < x < 480 + 640 and 286 + 2 * 420 / 3 < y < 286 + 420)


class Wiring(unittest.TestCase):
    def test_the_modal_parent_fixture_is_the_colour_the_gate_samples(self):
        source = (GUEST.parent / "tuna-vm-desktop-gates").read_text()
        self.assertRegex(source, r'(?m)^ROLES = .*"modal-parent"')
        self.assertIn("set_source_rgb({} / 255, {} / 255, {} / 255)".format(*wm.MODAL_PARENT_COLOR), source)
        self.assertIn('"modal_dim"', GUEST.read_text())

    def test_the_lane_lifecycle_and_images_carry_the_gates(self):
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        self.assertIn('on_tablet("wm-gates"', lane)
        self.assertIn("for gate in WM_GATES:", lane)
        self.assertIn("results.setdefault(CLEANUP_GATE,", lane)
        self.assertIn('x11_sockets = agent.run("wm-x11-sockets")', lane)
        self.assertIn("record_x11_cleanup(agent, x11_sockets, greeter_visible and product_logout, record, evidence)",
                      lane)
        lifecycle = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-lifecycle").read_text()
        self.assertIn('os.execv("/usr/libexec/tuna-vm-wm-gates"', lifecycle)
        for name in ("Containerfile", "Containerfile.published"):
            image = (ROOT / "packaging" / "marlin" / "vm-lane" / name).read_text()
            self.assertIn("COPY packaging/marlin/vm-lane/tuna-vm-wm-gates /usr/libexec/tuna-vm-wm-gates", image)
            self.assertIn("/usr/libexec/tuna-vm-wm-gates \\", image)
        self.assertTrue(os.access(GUEST, os.X_OK))


@unittest.skipUnless(shutil.which("Xvfb"), "no Xvfb to run the guest's Xlib client against")
class GuestXlib(unittest.TestCase):
    """The guest's ctypes Xlib client and reader against a real X server."""
    def setUp(self):
        self.runtime = tempfile.TemporaryDirectory()
        # Xvfb picks a free display and reports it once it accepts clients;
        # SIGTERM (not SIGKILL) lets it remove its socket and lock.
        ready, report = os.pipe()
        self.server = subprocess.Popen(["Xvfb", "-displayfd", str(report), "-screen", "0", "1280x800x24",
                                        "-nolisten", "tcp"], pass_fds=(report,),
                                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        os.close(report)
        self.addCleanup(self.server.wait)
        self.addCleanup(self.server.terminate)
        self.addCleanup(self.runtime.cleanup)
        with os.fdopen(ready) as stream:
            number = stream.readline().strip()
        self.assertTrue(number.isdigit(), "Xvfb did not start")
        self.display = f":{number}"

    def guest(self, *args):
        result = subprocess.run([sys.executable, str(GUEST), *args], capture_output=True, text=True, timeout=20,
                                env={**os.environ, "DISPLAY": self.display, "XDG_RUNTIME_DIR": self.runtime.name})
        return json.loads(result.stdout)

    def test_the_window_reports_focus_keys_and_window_manager_state(self):
        key = "0123456789abcdef"
        env = {**os.environ, "DISPLAY": self.display, "XDG_RUNTIME_DIR": self.runtime.name}
        # Its stderr carries Xlib's fatal-IO line when the server goes away.
        client = subprocess.Popen([sys.executable, str(GUEST), "--x11-window", "first", key, self.display], env=env,
                                  stderr=subprocess.DEVNULL)
        self.addCleanup(client.kill)
        path = Path(self.runtime.name, f"tuna-vm-wm-x11-first-{key}.json")
        deadline = time.monotonic() + 10
        while not (path.exists() and json.loads(path.read_text())["mapped"]):
            self.assertLess(time.monotonic(), deadline, "the Xlib window never mapped")
            time.sleep(0.05)
        state = json.loads(path.read_text())
        xid = state["xid"]
        self.assertEqual(state["wm_class"], "TunaVmWmFirst0123456789ab")
        # No window manager, the old behaviour as the X server shows it:
        # focus PointerRoot and no WM_STATE, so both checkers refuse it.
        read = self.guest("--x11-read", self.display, str(xid))
        self.assertEqual((read["focus"], read["wm_state"], read["net_wm_state"]), (1, None, []))
        self.assertTrue(wm.x_focus_problems(read, xid))
        self.assertTrue(wm.iconic_problems(read, False))
        if shutil.which("xdotool") and shutil.which("xprop"):
            subprocess.run(["xdotool", "windowfocus", "--sync", str(xid), "key", "x"], env=env, check=True)
            read = self.guest("--x11-read", self.display, str(xid))
            self.assertEqual(wm.x_focus_problems(read, xid), [])
            deadline = time.monotonic() + 5
            while json.loads(path.read_text())["keys"] < 1:
                self.assertLess(time.monotonic(), deadline, "the key never reached the window")
                time.sleep(0.05)
            for prop in (["-f", "WM_STATE", "32c", "-set", "WM_STATE", "3,0"],
                         ["-f", "_NET_WM_STATE", "32a", "-set", "_NET_WM_STATE", "_NET_WM_STATE_HIDDEN"]):
                subprocess.run(["xprop", "-id", str(xid), *prop], env=env, check=True)
            self.assertEqual(wm.iconic_problems(self.guest("--x11-read", self.display, str(xid)), True), [])
        self.assertEqual(self.guest("--x11-iconify", self.display, str(xid)), {"sent": True, "x_errors": 0})
        # A destroyed window is an X error, counted, not a probe exit.
        self.assertEqual(self.guest("--x11-read", self.display, "4194303")["x_errors"], 2)
        # The client exits with its server.
        self.server.terminate()
        client.wait(timeout=10)


if __name__ == "__main__":
    unittest.main()
