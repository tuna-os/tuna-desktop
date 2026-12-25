"""Harness logic of the installed lockdown gates (scripts/lib/vm_lockdown_gates.py):
V-LOCKDOWN-SHOW-PASSWORD, V-LOCKDOWN-USER-SWITCH, V-LOCK-BACKGROUND-COLORS,
V-LOCK-POWER-MENU and V-LOCKDOWN.
"""
import ast
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_lockdown_gates as lockdown  # noqa: E402
import subprocess as lockdown_subprocess  # noqa: E402


def valid_dconf():
    return {
        "profile_exists": True,
        "db_exists": True,
        "keys": {
            key: {"writable": False, "value": "true", "set_refused": True}
            for key in lockdown.LOCKDOWN_KEYS
        },
    }


def valid_probes():
    return {
        "screensaver_lock": {"rc": 1, "out": "Error: locked down"},
        "can_shutdown": {"rc": 0, "out": "(false,)"},
        "logout": {"rc": 1, "out": "Error: AccessDenied"},
        "screencast_dbus": {"rc": 1, "out": "Error: AccessDenied"},
        "portal_screenshot": {
            "rc": 0,
            "output": "error org.freedesktop.DBus.Error.AccessDenied Saving to disk is disabled",
            "file_created": False,
        },
        "scene": {"locked": False, "lock_screen_allowed": False},
    }


def load_guest_gates():
    """Load packaging/marlin/vm-lane/tuna-vm-desktop-gates as a module.

    The guest script resolves its session owner at import time, so the
    lookup is stubbed; nothing else at module level touches the system.
    """
    import importlib.util
    from importlib.machinery import SourceFileLoader

    path = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates"
    loader = SourceFileLoader("tuna_vm_desktop_gates", str(path))
    spec = importlib.util.spec_from_loader("tuna_vm_desktop_gates", loader)
    module = importlib.util.module_from_spec(spec)
    owner = mock.Mock()
    owner.pw_uid = 1000
    owner.pw_dir = "/home/tuna-test"
    with mock.patch("pwd.getpwnam", return_value=owner):
        spec.loader.exec_module(module)
    return module


class ExposedTextMasked(unittest.TestCase):
    def test_masked_is_uniform_not_one_codepoint(self):
        gates = load_guest_gates()
        masked = gates.exposed_text_masked
        # GTK picks the invisible character per font: U+2022 BULLET under
        # some fonts, U+25CF BLACK CIRCLE under Cantarell, the lock
        # screen's font. The U+2022-only check reported the VM's masked
        # entry as revealed in every state, so both codepoints (and any
        # other single repeated character) must read as masked.
        self.assertTrue(masked(["\u2022"] * 6))
        self.assertTrue(masked(["\u25CF"] * 6))
        self.assertTrue(masked(["*"] * 6))
        # The gate types "secret": revealed text is never uniform.
        self.assertFalse(masked(list("secret")))
        # A partial reveal is not masked either.
        self.assertFalse(masked(["\u25CF"] * 5 + ["s"]))
        self.assertFalse(masked(["s"] + ["\u25CF"] * 5))
        # Empty and single-character observations cannot distinguish
        # the states, so they fail closed instead of reading masked.
        self.assertFalse(masked([]))
        self.assertFalse(masked(["\u25CF"]))


class FixtureCommandHang(unittest.TestCase):
    """V-LOCKDOWN's owner-side gsettings queries run straight after
    V-LOGOUT, while the owner's user manager tears the old session down
    (one queue run had `gsettings writable` hang for its whole 15 s). A
    hang is reported with what the processes were blocked on and retried
    once after the manager is idle; the answer is still asserted, and a
    second hang still fails."""

    class Proc:
        def __init__(self, script, argv):
            self.pid = 4242
            self.returncode = None
            self._outcome = script.pop(0)
            self.argv = argv

        def communicate(self, timeout=None):
            if self._outcome == "hang" and timeout is not None:
                self._outcome = "killed"
                raise lockdown_subprocess.TimeoutExpired(self.argv, timeout)
            self.returncode = 0 if self._outcome not in ("killed", "fail") else 1
            return ("false\n" if self.returncode == 0 else "", "")

    def run_with(self, script):
        gates = load_guest_gates()
        idle_calls = []
        with mock.patch.object(gates.subprocess, "Popen",
                               side_effect=lambda argv, **_: self.Proc(script, argv)), \
                mock.patch.object(gates, "process_tree", return_value="4242 runuser S do_wait; 4243 gsettings S futex"), \
                mock.patch.object(gates.os, "killpg"), \
                mock.patch.object(gates, "await_user_manager_idle",
                                  side_effect=lambda: idle_calls.append(1) or []):
            result = gates.call_user_dconf("gsettings", "writable", "org.gnome.desktop.lockdown",
                                           "disable-command-line", timeout=1)
        return result, idle_calls

    def test_one_hang_is_retried_after_the_manager_is_idle(self):
        result, idle_calls = self.run_with(["hang", "ok"])
        self.assertEqual(result.stdout.strip(), "false")
        self.assertEqual(idle_calls, [1])

    def test_answer_without_hang_needs_no_wait(self):
        result, idle_calls = self.run_with(["ok"])
        self.assertEqual(result.returncode, 0)
        self.assertEqual(idle_calls, [])

    def test_two_hangs_fail_with_what_was_blocked(self):
        with self.assertRaises(RuntimeError) as caught:
            self.run_with(["hang", "hang"])
        message = str(caught.exception)
        self.assertIn("hung twice", message)
        self.assertIn("gsettings S futex", message)

    def test_a_refusal_is_not_retried(self):
        gates = load_guest_gates()
        script = ["fail"]
        with mock.patch.object(gates.subprocess, "Popen",
                               side_effect=lambda argv, **_: self.Proc(script, argv)):
            with self.assertRaises(gates.subprocess.CalledProcessError):
                gates.call_user_dconf("gsettings", "set", "x", "y", "false")
            script.append("fail")
            self.assertEqual(gates.call_user_dconf("gsettings", "set", "x", "y", "false",
                                                   check=False).returncode, 1)


class Observations(unittest.TestCase):
    def test_password_entry_observations(self):
        before = {"found": True, "text_role": "password text", "peek_showing": True, "peek_label": "Show Text", "peek_extents": [500, 400, 16, 16], "text_chars": 6, "text_masked": True, "text_revealed": False}
        revealed = {"found": True, "text_role": "password text", "peek_showing": True, "peek_label": "Hide Text", "peek_extents": [500, 400, 16, 16], "text_chars": 6, "text_masked": False, "text_revealed": True}
        locked = {"found": True, "text_role": "password text", "peek_showing": False, "peek_label": "Show Text", "peek_extents": [500, 400, 16, 16], "text_chars": 6, "text_masked": True, "text_revealed": False}
        blocked = {"found": True, "text_role": "password text", "peek_showing": False, "peek_label": "Show Text", "peek_extents": [500, 400, 16, 16], "text_chars": 6, "text_masked": True, "text_revealed": False}
        restored = {"found": True, "text_role": "password text", "peek_showing": True, "peek_label": "Show Text", "peek_extents": [500, 400, 16, 16], "text_chars": 6, "text_masked": True, "text_revealed": False}
        self.assertEqual(lockdown.password_entry_problems(before, revealed, locked, blocked, restored), [])
        self.assertTrue(lockdown.password_entry_problems(before, before, locked, blocked, restored))
        self.assertTrue(lockdown.password_entry_problems(before, revealed, before, blocked, restored))
        self.assertTrue(lockdown.password_entry_problems(before, revealed, locked, revealed, restored))
        self.assertTrue(lockdown.password_entry_problems(before, revealed, locked, blocked, locked))
        # The reveal signal is the entry's exposed text, not the entry role
        # and not the peek label: GtkPasswordEntry always reports
        # "password text", so a "text" role must never be accepted as the
        # reveal, and a click that leaves the text masked has not revealed
        # even if the label flipped. Conversely a label that never flips
        # while the text reveals is a stale announcement, not a failed
        # reveal, so it is not a problem here.
        wrong_role = dict(revealed, text_role="text")
        self.assertTrue(lockdown.password_entry_problems(before, wrong_role, locked, blocked, restored))
        still_masked = dict(revealed, text_masked=True, text_revealed=False)
        self.assertTrue(lockdown.password_entry_problems(before, still_masked, locked, blocked, restored))
        unflipped = dict(revealed, peek_label="Show Text")
        self.assertEqual(lockdown.password_entry_problems(before, unflipped, locked, blocked, restored), [])
        unmasked_before = dict(before, text_masked=False, text_revealed=True)
        self.assertTrue(lockdown.password_entry_problems(unmasked_before, revealed, locked, blocked, restored))
        unmasked_before_label = dict(before, peek_label="Hide Text")
        self.assertTrue(lockdown.password_entry_problems(unmasked_before_label, revealed, locked, blocked, restored))
        revealed_locked = dict(locked, text_masked=False, text_revealed=True)
        self.assertTrue(lockdown.password_entry_problems(before, revealed, revealed_locked, blocked, restored))
        unrestored_label = dict(restored, peek_label="Hide Text")
        self.assertTrue(lockdown.password_entry_problems(before, revealed, locked, blocked, unrestored_label))

    def test_dconf_lock_problems(self):
        self.assertEqual(lockdown.dconf_lock_problems(valid_dconf()), [])
        broken = valid_dconf()
        broken["keys"]["disable-save-to-disk"]["writable"] = True
        broken["keys"]["disable-lock-screen"]["set_refused"] = False
        broken["keys"]["disable-log-out"]["value"] = "false"
        problems = lockdown.dconf_lock_problems(broken)
        self.assertEqual(len(problems), 3)

    def test_lockdown_menu_problems(self):
        good = [{"toplevel": "Top Bar", "name": "Suspend", "role": "button"}]
        self.assertEqual(lockdown.lockdown_menu_problems(good), [])
        bad = good + [{"toplevel": "Top Bar", "name": "Switch User…", "role": "button"}]
        self.assertTrue(lockdown.lockdown_menu_problems(bad))
        self.assertTrue(lockdown.lockdown_menu_problems([]))

    def test_lockdown_probes_problems(self):
        self.assertEqual(lockdown.lockdown_probes_problems(valid_probes()), [])
        for mutator in (
            lambda p: p["screensaver_lock"].update(rc=0),
            lambda p: p["can_shutdown"].update(out="(true,)"),
            lambda p: p["logout"].update(rc=0),
            lambda p: p["screencast_dbus"].update(rc=0),
            lambda p: p["portal_screenshot"].update(output="accepted (true, '/tmp/a.png')"),
            lambda p: p["portal_screenshot"].update(file_created=True),
            lambda p: p["scene"].update(locked=True),
            lambda p: p["scene"].update(lock_screen_allowed=True),
        ):
            probe = valid_probes()
            mutator(probe)
            self.assertTrue(lockdown.lockdown_probes_problems(probe))

    def test_lockdown_save_to_disk_problems(self):
        before = {"screenshots": 1, "screencasts": 0, "gst_launch": True, "pipewire_capture_nodes": []}
        after_shot = {"screenshots": 1, "screencasts": 0, "gst_launch": True, "pipewire_capture_nodes": []}
        after_cast = {"screenshots": 1, "screencasts": 0, "gst_launch": True, "pipewire_capture_nodes": []}
        notify = [{"name": "Screencast Failed to Start", "toplevel": "Top Bar"}]
        self.assertEqual(
            lockdown.lockdown_save_to_disk_problems(
                before,
                after_shot,
                after_cast,
                "tuna-shell-gtk: screenshot kept on the clipboard (disable-save-to-disk)\n",
                "tuna-shell-gtk: screencast did not start: Saving to disk is disabled\n",
                notify,
            ),
            [],
        )
        self.assertTrue(
            lockdown.lockdown_save_to_disk_problems(
                before, {"screenshots": 2}, after_cast,
                "screenshot kept on the clipboard (disable-save-to-disk)",
                "screencast did not start: Saving to disk is disabled", notify,
            )
        )
        self.assertTrue(
            lockdown.lockdown_save_to_disk_problems(
                before, after_shot, {"screencasts": 0, "pipewire_capture_nodes": [42]},
                "screenshot kept on the clipboard (disable-save-to-disk)",
                "screencast did not start: Saving to disk is disabled", notify,
            )
        )


class Pixels:
    """A framebuffer's bytes, computed only where they are read."""

    def __init__(self, color_at):
        self.color_at = color_at

    def __getitem__(self, span):
        y, x = divmod(span.start // 3, lockdown.WIDTH)
        return bytes(self.color_at(x, y))


class SimulatedWorld:
    DESKTOP = {"picture-uri": "file:///day.jxl", "picture-uri-dark": "", "picture-options": "zoom",
               "primary-color": "#023c88", "secondary-color": "#5789ca", "color-shading-type": "solid",
               "accent-color": "blue"}
    SCREENSAVER = {"picture-options": "zoom", "primary-color": "#023c88", "secondary-color": "#5789ca",
                   "color-shading-type": "solid", "restart-enabled": "false"}
    POWER, ROWS, CANCEL = [1230, 4, 32, 24], [1100, 48, 160, 40], [500, 460, 120, 40]

    def __init__(self, serial_path, quirk=None):
        self.quirk = quirk
        self.desktop, self.screensaver = dict(self.DESKTOP), dict(self.SCREENSAVER)
        self.faded = self.rows_open = self.card = False
        self.reboot_asked = self.suspended = self.escape_lost = False
        self.pointer = (0, 0)
        self.serial_path = Path(serial_path)
        self.serial_path.write_text("")
        self.locked = False
        self.curtain_up = False
        self.revealed = False
        self.typed = ""
        self.dconf_locked = False
        self.disable_show_password = False
        self.disable_user_switching = False
        self.has_multiple_users = False
        self.power_menu_open = False
        self.qs_open = False
        self.screenshot_open = False
        self.notify_open = False
        self.notifications = []
        self.focused = None
        self.closed = False

    def log(self, line):
        with self.serial_path.open("a") as fh:
            fh.write(line + "\n")

    def keys(self, *names):
        if names == ("meta_l", "l"):
            if self.dconf_locked:
                self.log("tuna-compositor: lock shortcut refused by administrator policy")
            else:
                self.locked = self.faded = True
                self.rows_open = False
                self.curtain_up = False
                self.revealed = False
                self.typed = ""
        elif names == ("meta_l", "s"):
            self.qs_open = True
            self.power_menu_open = False
            self.focused = "Lock Screen" if not self.dconf_locked else "Power Off Menu"
        elif names == ("alt", "f2"):
            if self.dconf_locked:
                self.log("tuna-shell-gtk: run dialog refused by administrator policy")
        elif names == ("shift", "sysrq"):
            if self.dconf_locked:
                self.log("tuna-shell-gtk: screenshot kept on the clipboard (disable-save-to-disk)")
        elif names == ("ctrl", "shift", "alt", "r"):
            self.screenshot_open = True
        elif names == ("meta_l", "v"):
            self.notify_open = True
        elif names == ("tab",):
            self.focused = "Power Off Menu"
        elif names == ("ret",):
            if self.screenshot_open:
                self.screenshot_open = False
                if self.dconf_locked:
                    self.log("tuna-shell-gtk: screencast did not start: Saving to disk is disabled")
                    self.notifications.append("Screencast Failed to Start")
            elif self.qs_open and self.focused == "Power Off Menu":
                self.power_menu_open = True
            elif self.locked and self.curtain_up and self.typed == "tuna":
                self.locked = False
                self.curtain_up = False
                self.typed = ""
                # The confirmation comes only now, over the desktop.
                self.card = self.quirk == "late-card"
            elif not self.qs_open and not self.locked:
                # GDM login
                self.log("tuna-compositor: drm: output Virtual-1 1280x800")
                self.log("tuna-shell-gtk: keybindings: ready")
        elif names == ("esc",) and self.card:
            self.card = False
        elif names == ("esc",) and self.rows_open:
            # "rows-stay" loses one Escape, so the cleanup can still unlock.
            self.rows_open = self.quirk == "rows-stay" and not self.escape_lost
            self.escape_lost = True
        elif names == ("esc",):
            if self.locked:
                self.curtain_up = False
                self.typed = ""
                self.revealed = False
            self.qs_open = False
            self.power_menu_open = False
            self.notify_open = False
            self.screenshot_open = False

    def type_text(self, text):
        self.typed = text

    def cmd(self, name, **args):
        if name == "screendump":
            Path(args["filename"]).write_bytes(b"")
            return
        assert name == "input-send-event", name
        at = tuple(event["data"]["value"] for event in args["events"])
        if at != self.pointer:
            self.pointer, self.faded = at, False

    def frame(self, path):
        Path(path).write_bytes(b"")

    def read_ppm(self, _path):
        return lockdown.WIDTH, lockdown.HEIGHT, Pixels(self.color_at)

    def color_at(self, x, y):
        if self.faded:
            return (0, 0, 0)
        shown = self.locked or self.quirk == "unlocks"  # its last frame stays up
        keys = self.desktop if not shown or self.quirk == "desktop-colours" else self.screensaver
        if keys["picture-options"] != "none":
            return (90, 120, 60)
        first, second = (tuple(int(keys[key][i:i + 2], 16) for i in (1, 3, 5))
                         for key in ("primary-color", "secondary-color"))
        shading = keys["color-shading-type"]
        if self.quirk == "secondary-in-solid" and second == (0, 255, 0) and shading == "solid":
            first = second
        at = {"solid": 0, "horizontal": x / lockdown.WIDTH, "vertical": y / lockdown.HEIGHT}[shading]
        dim = 0.65 if shown and self.quirk != "undimmed" else 1
        return tuple(round((a + (b - a) * at) * dim) for a, b in zip(first, second))

    def power_shown(self):
        return self.locked

    def power_rows(self):
        offered = self.screensaver["restart-enabled"] == "true" or self.quirk == "restart-at-default"
        names = [] if self.quirk == "no-suspend" else ["Suspend"]
        names += ["Restart…", "Power Off…"] if offered else []
        x, y, w, h = self.ROWS
        return [(name, [x, y + i * h, w, h]) for i, name in enumerate(names)]

    def lock_nodes(self):
        def node(name, role, extents):
            return {"name": name, "toplevel": "Lock Screen" if self.locked else "End Session", "role": role, "focused": False, "extents": extents}
        nodes = [node("Lock Screen", "frame", [0, 0, lockdown.WIDTH, lockdown.HEIGHT])] if self.locked else []
        if self.power_shown():
            nodes.append(node("Power", "toggle button", self.POWER))
            if self.rows_open:
                nodes += [node(name, "button", rect) for name, rect in self.power_rows()]
        if self.card:
            nodes += [node("The system will restart automatically in 59 seconds", "label", [400, 400, 480, 20]),
                      node("Cancel", "button", self.CANCEL)]
        return nodes

    def power_click(self, x, y):
        """Whether the lock screen's power controls took this click."""
        def on(rect):
            return lockdown.inside((x, y), rect)
        if self.card:
            if on(self.CANCEL) and self.quirk != "cancel-ignored":
                self.card = False
            return True
        if self.power_shown() and on(self.POWER):
            self.rows_open = not self.rows_open
            return True
        if self.rows_open:
            for name, rect in self.power_rows():
                if on(rect) and name == "Suspend":
                    self.suspended = True
                elif on(rect):
                    self.reboot_asked = True
                    self.card = self.quirk != "late-card"
            self.rows_open = False
            return True
        return False

    def click(self, x, y):
        if self.locked and self.power_click(x, y):
            return
        if self.locked and not self.curtain_up and y > 400:
            self.curtain_up = True
        elif self.locked and self.curtain_up and 700 <= x <= 740 and 440 <= y <= 480:
            if not self.disable_show_password:
                self.revealed = not self.revealed

    def run(self, action, *args, timeout=None):
        if action == "gates-state":
            return {"fixtures": {}, "scene": {"locked": self.locked, "lock_screen_allowed": not self.dconf_locked,
                                              "manual_fade": {"phase": "lit" if self.faded else "off"}}}
        if action == "gates-appearance":
            if args[0] == "set":
                self.desktop[args[1]] = args[2]
            return dict(self.desktop)
        if action == "gates-screensaver":
            if args[0] == "set":
                if self.quirk == "set-fails" and args[2] == "vertical":
                    return {"gates_error": "RuntimeError: no gsettings"}
                self.screensaver[args[1]] = args[2]
            elif args[0] == "restore":
                self.screensaver[args[1]] = self.SCREENSAVER[args[1]]
                self.rows_open = self.rows_open and self.power_shown()  # lock.rs sync_power_menu
            if self.quirk == "unlocks" and self.screensaver["color-shading-type"] == "horizontal":
                self.locked = False
            return dict(self.screensaver)
        if action == "gates-password-entry":
            return {
                "found": self.locked and self.curtain_up,
                "text_role": "password text",
                "peek_showing": not self.disable_show_password,
                "peek_label": "Hide Text" if self.revealed else "Show Text",
                "peek_extents": [708, 448, 24, 24],
                "entry_extents": [500, 440, 260, 40],
                "text_chars": len(self.typed),
                "text_masked": bool(self.typed) and not self.revealed,
                "text_revealed": bool(self.typed) and self.revealed,
                "scene": {"locked": self.locked},
            }
        if action == "gates-lockdown-setting":
            sub, key, *rest = args
            val = True if (sub == "set" and rest[0] == "true") else False
            if key == "disable-show-password":
                self.disable_show_password = val
                if val:
                    self.revealed = False
            elif key == "disable-user-switching":
                self.disable_user_switching = val
            return {"key": key, "value": "true" if val else "false"}
        if action == "gates-switch-user-fixture":
            self.has_multiple_users = (args[0] == "start")
            return {"exists": self.has_multiple_users, "has_multiple_users": self.has_multiple_users}
        if action == "gates-a11y":
            nodes = self.lock_nodes()
            if self.qs_open:
                if not self.dconf_locked:
                    nodes.append({"name": "Lock Screen", "toplevel": "Top Bar", "role": "button", "focused": self.focused == "Lock Screen"})
                nodes.append({"name": "Power Off Menu", "toplevel": "Top Bar", "role": "button", "focused": self.focused == "Power Off Menu"})
                if self.power_menu_open:
                    nodes.append({"name": "Suspend", "toplevel": "Top Bar", "role": "button", "focused": False})
                    if not self.dconf_locked:
                        for row in ("Log Out…", "Restart…", "Power Off…"):
                            nodes.append({"name": row, "toplevel": "Top Bar", "role": "button", "focused": False})
                    if self.has_multiple_users and not self.disable_user_switching and not self.dconf_locked:
                        nodes.append({"name": "Switch User…", "toplevel": "Top Bar", "role": "button", "focused": False})
            if self.locked and self.curtain_up and self.has_multiple_users and not self.disable_user_switching:
                nodes.append({"name": "Log in as another user", "toplevel": "Lock Screen", "role": "button", "focused": False})
            if self.screenshot_open:
                nodes.append({"name": "Capture", "toplevel": "Screenshot", "role": "button", "focused": True})
            if self.notify_open:
                for title in self.notifications:
                    nodes.append({"name": title, "toplevel": "Top Bar", "role": "label", "focused": False})
            return {"nodes": nodes, "scene": {"locked": self.locked}}
        if action == "gates-dconf-lockdown":
            if args[0] == "install":
                self.dconf_locked = True
                return valid_dconf()
            if args[0] == "verify":
                return valid_dconf()
            if args[0] == "remove":
                self.dconf_locked = False
                return {"restored": True}
        if action == "gates-lockdown-probes":
            return valid_probes()
        if action == "gates-media-state":
            return {"screenshots": 0, "screencasts": 0, "gst_launch": True, "pipewire_capture_nodes": [], "scene": {"locked": False}}
        raise AssertionError(f"unexpected action {action} {args}")

    def close(self):
        self.closed = True


class LockScreenKeys(unittest.TestCase):
    """V-LOCK-BACKGROUND-COLORS and V-LOCK-POWER-MENU, each alone. Whatever
    happens the settings are back, no confirmation is left counting down and
    the session is unlocked for the gates after it."""

    def run_gate(self, name, body, quirk=None):
        records, now = {}, [0.0]

        def sleep(seconds):
            now[0] += seconds

        def monotonic():
            now[0] += 0.01
            return now[0]
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(lockdown.time, "sleep", sleep), \
                mock.patch.object(lockdown.time, "monotonic", monotonic):
            world = SimulatedWorld(Path(tmp) / "serial.log", quirk)
            gates = lockdown.Gates(world, world, tmp, lambda gate, ok, text: records.__setitem__(gate, (ok, text)),
                                   world.read_ppm, name="lockdown-gates")
            gates.gate(name, lambda: body(gates))
        self.assertEqual(world.desktop, world.DESKTOP)
        self.assertEqual(world.screensaver, world.SCREENSAVER)
        self.assertFalse(world.card, "a countdown was left running")
        self.assertFalse(world.locked)
        return records[name], world

    def colors(self, quirk=None):
        return self.run_gate("V-LOCK-BACKGROUND-COLORS", lockdown._run_lock_background_colors, quirk)[0]

    def power(self, quirk=None):
        return self.run_gate("V-LOCK-POWER-MENU", lockdown._run_lock_power_menu, quirk)

    def test_the_lock_screens_own_dimmed_colours_pass(self):
        ok, text = self.colors()
        self.assertTrue(ok, text)

    def test_wrong_lock_colours_fail(self):
        for quirk, message in (("desktop-colours", "did not paint the lock's primary-color red"),
                               ("undimmed", "did not paint the lock's primary-color red"),
                               ("secondary-in-solid", "secondary-color changed a solid lock background"),
                               ("set-fails", "no gsettings"),
                               ("unlocks", "did not stay locked")):
            with self.subTest(quirk=quirk):
                ok, text = self.colors(quirk)
                self.assertFalse(ok)
                self.assertIn(message, text)

    def test_the_power_menu_passes_and_only_ever_cancels(self):
        (ok, text), world = self.power()
        self.assertTrue(ok, text)
        self.assertTrue(world.reboot_asked)
        self.assertFalse(world.suspended, "the gate pressed Suspend on the VM")

    def test_wrong_power_menus_fail(self):
        for quirk, message in (("restart-at-default", "restart-enabled at its default"),
                               ("no-suspend", "restart-enabled at its default"),
                               ("rows-stay", "Escape left"),
                               ("cancel-ignored", "Cancel left"),
                               ("late-card", "no confirmation")):
            with self.subTest(quirk=quirk):
                (ok, text), _world = self.power(quirk)
                self.assertFalse(ok)
                self.assertIn(message, text)


class GuestScreensaver(unittest.TestCase):
    """gates-screensaver: five keys of one schema, checked before any write."""

    def setUp(self):
        self.guest = load_guest_gates()
        self.defaults = dict(SimulatedWorld.SCREENSAVER)
        # What the user has set; the other keys are at their defaults.
        self.user = {"primary-color": "rgb(2,60,136)"}
        self.writes = []
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.guest.SCREENSAVER_SAVED = Path(directory.name, "screensaver.json")

        def call_user(*command, timeout=15):
            if command[-1] == "--screensaver-user-keys":
                return json.dumps(sorted(self.user))
            program, verb, schema, key, *value = command
            self.assertEqual((program, schema), ("gsettings", "org.gnome.desktop.screensaver"))
            if verb == "get":
                current = {**self.defaults, **self.user}[key]
                return current if key == "restart-enabled" else repr(current)
            self.writes.append((verb, key))
            if verb == "reset":
                self.user.pop(key, None)
            else:
                self.user[key] = value[0] if key == "restart-enabled" else ast.literal_eval(value[0])
            return ""
        self.guest.call_user = call_user

    def test_restore_puts_back_the_users_value_or_resets(self):
        before = dict(self.user)
        original = self.guest.screensaver("get")
        self.assertEqual(original, {**self.defaults, **before})
        for key, value in (("picture-options", "none"), ("primary-color", "#ff0000"),
                           ("secondary-color", "#0000ff"), ("color-shading-type", "vertical"),
                           ("restart-enabled", "true")):
            self.assertEqual(self.guest.screensaver("set", key, value), {key: value})
        self.guest.screensaver("get")  # a later get keeps the first originals
        for key in original:
            self.assertEqual(self.guest.screensaver("restore", key), {key: original[key]})
        self.assertEqual(self.user, before)
        self.assertIn(("reset", "restart-enabled"), self.writes)

    def test_other_keys_and_values_are_refused_before_any_write(self):
        with self.assertRaises(ValueError):
            self.guest.screensaver("set", "restart-enabled", "true")  # nothing kept to restore yet
        self.guest.screensaver("get")
        for args in (("set", "lock-enabled", "false"), ("set", "picture-uri", "file:///etc/passwd"),
                     ("set", "restart-enabled", "yes"), ("set", "restart-enabled"), ("set",),
                     ("set", "primary-color", "red"), ("set", "primary-color", "#ff0000\n"),
                     ("set", "color-shading-type", "diagonal"), ("set", "picture-options", "tiled"),
                     ("restore", "lock-delay"), ("restore", "restart-enabled", "true"), ("restore",),
                     ("get", "restart-enabled"), ("reset", "restart-enabled")):
            with self.subTest(args=args), self.assertRaises(ValueError):
                self.guest.screensaver(*args)
        self.assertEqual(self.writes, [])

    def test_the_desktops_keys_stay_apart(self):
        self.assertEqual(self.guest.APPEARANCE["primary-color"][0], "org.gnome.desktop.background")
        self.assertNotIn("restart-enabled", self.guest.APPEARANCE)

    def test_the_scene_carries_the_manual_locks_fade(self):
        with tempfile.TemporaryDirectory() as directory:
            self.guest.SCENE = Path(directory, "state.json")
            self.guest.SCENE.write_text(json.dumps({"locked": True, "transitions": {"manual_fade": {"phase": "lit"}}}))
            self.assertEqual(self.guest.scene()["manual_fade"], {"phase": "lit"})
            self.guest.SCENE.write_text("{}")
            self.assertIsNone(self.guest.scene()["manual_fade"])


class EndToEnd(unittest.TestCase):
    def test_live_and_locked_dconf_pass(self):
        with tempfile.TemporaryDirectory() as tmp:
            serial = Path(tmp) / "serial.log"
            world = SimulatedWorld(serial)
            records = {}

            def record(name, ok, desc):
                records[name] = (ok, desc)

            with mock.patch.object(lockdown.time, "sleep", return_value=None):
                lockdown.run_live(world, world, tmp, record, world.read_ppm)
                for name in ("V-LOCK-BACKGROUND-COLORS", "V-LOCK-POWER-MENU"):
                    self.assertTrue(records[name][0], records[name])
                self.assertTrue(records["V-LOCKDOWN-SHOW-PASSWORD"][0], records["V-LOCKDOWN-SHOW-PASSWORD"])
                self.assertTrue(records["V-LOCKDOWN-USER-SWITCH"][0], records["V-LOCKDOWN-USER-SWITCH"])
                self.assertFalse(world.has_multiple_users)
                self.assertFalse(world.locked)

                lockdown.run_locked_dconf(
                    world,
                    "unused",
                    tmp,
                    str(serial),
                    record,
                    lambda *_: None,
                    await_login=lambda *_: (True, {"session": "ok"}),
                    read_text=lambda p: Path(p).read_text(),
                    drm_re=re.compile(r"tuna-compositor: drm: output (\S+) (\d+)x(\d+)"),
                    shell_re=re.compile(r"tuna-shell-gtk: keybindings:"),
                    guest_agent_cls=lambda *_: world,
                )
            self.assertTrue(records["V-LOCKDOWN"][0], records["V-LOCKDOWN"])
            self.assertFalse(world.dconf_locked)
            self.assertFalse(world.has_multiple_users)
            self.assertTrue(world.closed)

    def test_every_live_gate_is_listed_and_so_recorded_when_never_reached(self):
        self.assertEqual(lockdown.GATES, ("V-LOCKDOWN-SHOW-PASSWORD", "V-LOCKDOWN-USER-SWITCH",
                                          "V-LOCK-BACKGROUND-COLORS", "V-LOCK-POWER-MENU", "V-LOCKDOWN"))

    def test_desktop_gates_helper_structure(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        for action in (
            "gates-password-entry",
            "gates-lockdown-setting",
            "gates-switch-user-fixture",
            "gates-dconf-lockdown",
            "gates-media-state",
            "gates-lockdown-probes",
            "gates-screensaver",
        ):
            self.assertIn(f'action == "{action}"', source)
        self.assertIn("call_user_dconf", source)


if __name__ == "__main__":
    unittest.main()
