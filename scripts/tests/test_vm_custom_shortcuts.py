"""Harness logic of V-CUSTOM-SHORTCUTS and V-NUMLOCK-PERSIST
(scripts/lib/vm_custom_shortcuts.py, #346).

Both gates run end to end against a simulated guest: a Keyboard panel that
answers only to real key events, gsd-media-keys running the saved shortcuts,
and a compositor that remembers Num Lock. Each fault fails its own gate. The
guest probe's actions (packaging/marlin/vm-lane/tuna-vm-wm-gates) run against
a fake session.
"""
import importlib.machinery
import importlib.util
import json
import os
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_custom_shortcuts as gates  # noqa: E402

GUEST = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-wm-gates"
# A shortcut the image ships, which the gate must leave alone.
SHIPPED = {"path": "/shipped/", "name": "terminal", "command": "ptyxis", "binding": "<Control><Alt>t"}


class Guest:
    """The guest, its Settings window, and QEMU's keyboard."""

    def __init__(self, fault=None, shipped=(SHIPPED,)):
        self.fault, self.clock, self.boot = fault, 0.0, 1
        self.shortcuts = [dict(row) for row in shipped]
        self.installed, self.ran = False, 0
        self.page, self.focus, self.form = None, 0, {}
        self.settings = {"remember-numlock-state": "false", "numlock-state": "false"}
        self.num_lock = False
        self.poisoned = False
        self.hang = None  # (guest, action) -> whether this probe times out
        self.keys_log = []

    # -- time --
    def monotonic(self):
        return self.clock

    def sleep(self, seconds):
        self.clock += seconds

    # -- the Keyboard panel --
    def controls(self):
        custom = [(row["name"], "list item") for row in self.shortcuts]
        return {None: [], "panel": [("View and Customize Shortcuts", "button")],
                "categories": [("Custom Shortcuts", "button")],
                "custom": custom + [("Add Shortcut" if custom else "Add Shortcut…", "button")],
                "add": [("Name", "text"), ("Command", "text"), ("Shortcut", "list item"), ("Add", "button")],
                "capture": [], "edit": [("Command", "text"), ("Remove", "button")]}[self.page]

    def tree(self):
        nodes = [{"name": "Settings", "role": "frame", "ancestors": [], "showing": True, "focused": False}]
        for index, (name, role) in enumerate(self.controls()):
            own = len(nodes)
            nodes.append({"name": name, "role": role, "ancestors": [0], "showing": True,
                          "focused": index == self.focus})
            for text in self.labels(name):
                nodes.append({"name": text, "role": "label", "ancestors": [0, own], "showing": True,
                              "focused": False})
        if self.page == "capture":
            nodes.append({"name": "Enter the new shortcut", "role": "label", "ancestors": [0], "showing": True,
                          "focused": False})
        return nodes

    def labels(self, name):
        if self.page == "add" and name == "Shortcut" and self.form.get("chord"):
            return ["Ctrl+Alt+Y"]
        if self.page == "custom":
            return ["Ctrl+Alt+Y" for row in self.shortcuts
                    if row["name"] == name and row["binding"] == gates.SAVED]
        return []

    def activate(self):
        name = self.controls()[self.focus][0]
        if name == "View and Customize Shortcuts":
            self.page = "categories"
        elif name == "Custom Shortcuts":
            self.page = "custom"
        elif name.startswith("Add Shortcut"):
            self.page, self.form = "add", {}
        elif name == "Shortcut":
            self.page = "capture"
        elif name == "Add":
            if self.fault != "add-saves-nothing":
                self.shortcuts.append({"path": "/custom0/", "name": self.form.get("Name", ""),
                                       "command": self.form.get("Command", ""), "binding": self.form["chord"]})
            self.page = "custom"
        elif name == "Remove":
            if self.fault != "remove-keeps":
                self.shortcuts = [row for row in self.shortcuts if row["name"] != self.form["editing"]]
            self.page = "custom"
        else:
            self.page, self.form = "edit", {"editing": name}
        self.focus = 0

    # -- QEMU --
    def frame(self, path):
        Path(path).write_bytes(b"png")

    def type_text(self, text):
        for character in text:
            self.keys({" ": "spc", "-": "minus", "/": "slash", ".": "dot"}.get(character, character))

    def keys(self, *names):
        self.clock += 0.2
        self.keys_log.append(names)
        if names == ("num_lock",):
            self.num_lock = not self.num_lock
            if self.settings["remember-numlock-state"] == "true" and self.fault != "numlock-not-saved":
                self.settings["numlock-state"] = str(self.num_lock).lower()
            return
        if names == gates.CHORD:
            if self.page == "capture":
                self.page, self.form["chord"], self.focus = "add", gates.SAVED, 2
                return
            if any(row["binding"] == gates.SAVED and row["command"] == gates.COMMAND for row in self.shortcuts):
                if not (self.fault == "dead-after-login" and self.boot == 2):
                    self.ran += 2 if self.fault == "runs-twice" else 1
            elif self.fault == "chord-taken":
                self.ran += 1
            return
        if self.page is None:
            return
        if names in (("tab",), ("down",), ("up",)):
            if self.fault != "tab-does-nothing":
                self.focus = (self.focus + (-1 if names == ("up",) else 1)) % len(self.controls())
        elif names == ("ret",):
            self.activate()
        elif len(names) == 1:
            field = self.controls()[self.focus][0]
            character = {"spc": " ", "minus": "-", "slash": "/", "dot": "."}.get(names[0], names[0])
            self.form[field] = self.form.get(field, "") + character

    def reboot(self):
        self.boot += 1
        self.page = None
        self.num_lock = (self.settings["remember-numlock-state"] == "true"
                         and self.settings["numlock-state"] == "true" and self.fault != "numlock-not-restored")
        if self.fault == "shortcut-lost":
            self.shortcuts = [row for row in self.shortcuts if row["command"] != gates.COMMAND]

    # -- the guest agent --
    def run(self, action, *arguments, **_):
        assert not self.poisoned, "a poisoned connection was used again"
        self.clock += 0.3
        if action == self.fault or (self.hang and self.hang(self, action)):
            self.poisoned = True
            raise TimeoutError(action)
        if action == "wm-shortcut-observe":
            return {"boot_id": "boot-1" if self.fault == "same-boot" else f"boot-{self.boot}",
                    "shortcuts": [dict(row) for row in self.shortcuts], "ran": self.ran, "gsd_media_keys": [900],
                    "focused_app_id": gates.SETTINGS_APP if self.page else None,
                    "keyboard": {"num_lock": self.num_lock, "numlock_saving": False},
                    "numlock_settings": dict(self.settings)}
        if action == "wm-shortcut-fixture":
            self.installed, self.ran = arguments == ("install",), 0
            return {"installed": self.installed}
        if action == "wm-shortcut-settings":
            self.page, self.focus = ("panel" if arguments == ("open",) else None), 0
            return {}
        if action == "wm-shortcut-tree":
            return {"nodes": self.tree()}
        assert action == "wm-numlock-set", action
        name, value = arguments
        self.settings[name] = value
        return {name: value}


class Run(unittest.TestCase):
    def drive(self, kind, fault=None, shipped=(SHIPPED,), prepare=None):
        with tempfile.TemporaryDirectory() as out:
            guest, recorded = Guest(fault, shipped), {}
            if prepare:
                prepare(guest)

            def record(gate, ok, detail):
                self.assertNotIn(gate, recorded, "one verdict per gate")
                recorded[gate] = (ok, detail)
            with mock.patch.object(gates, "time", guest):
                gate = kind(out, record, guest)
                gate.before(guest)
                guest.poisoned = False
                guest.reboot()
                gate.after(guest)
                gate.finish()
                gate.finish()
            report = json.loads(Path(out, gate.REPORT).read_text())
            self.files = os.listdir(out)
        return guest, recorded[gate.GATE], report

    def test_a_shortcut_added_in_settings_runs_after_a_reboot_and_is_removed(self):
        for shipped in ((SHIPPED,), ()):
            with self.subTest(shipped=shipped):
                guest, (ok, detail), report = self.drive(gates.CustomShortcuts, shipped=shipped)
                self.assertTrue(ok, detail)
                self.assertIn("boot-1 -> boot-2", detail)
                self.assertEqual(guest.shortcuts, [dict(row) for row in shipped])
                self.assertFalse(guest.installed, "the command and its output are removed")
                self.assertEqual([report[step]["ran"] for step in ("unadded", "pressed", "restarted", "relogged",
                                                                   "removed")], [0, 1, 1, 2, 2])
                self.assertTrue(any(name.endswith("-a11y.json") for name in self.files))
                self.assertTrue(any(name.endswith(".png") for name in self.files))

    def test_each_shortcut_fault_fails_the_gate(self):
        for fault, message in (("chord-taken", "before Add"),
                               ("add-saves-nothing", "does not show Ctrl+Alt+Y"),
                               ("runs-twice", "ran the command 2 times"),
                               ("shortcut-lost", "after the reboot"),
                               ("dead-after-login", "after the login"),
                               ("remove-keeps", "still there"),
                               ("same-boot", "boot ID did not change"),
                               ("tab-does-nothing", "no key ever focused"),
                               ("wm-shortcut-tree", "TimeoutError"),
                               ("wm-shortcut-fixture", "TimeoutError")):
            with self.subTest(fault=fault):
                _, (ok, detail), _ = self.drive(gates.CustomShortcuts, fault)
                self.assertFalse(ok, detail)
                self.assertIn(message, detail)

    def test_a_failed_run_still_removes_what_it_added(self):
        for fault in ("runs-twice", "dead-after-login"):
            with self.subTest(fault=fault):
                guest, (ok, _), _ = self.drive(gates.CustomShortcuts, fault)
                self.assertFalse(ok)
                self.assertEqual(guest.shortcuts, [SHIPPED])
                self.assertFalse(guest.installed)

    def test_cleanup_goes_on_after_a_step_that_fails(self):
        """A Remove that keeps failing still takes the command away, and a Num
        Lock that will not go back still gets its keys back."""
        guest, (ok, _), _ = self.drive(gates.CustomShortcuts, "remove-keeps")
        self.assertFalse(ok)
        self.assertFalse(guest.installed)
        self.assertIsNone(guest.page)

        def stuck(app, action):
            """The restore's key press changes nothing."""
            if action == "wm-shortcut-observe" and app.boot == 2:
                app.num_lock = True
            return False
        guest, (ok, detail), report = self.drive(gates.NumlockPersist,
                                                 prepare=lambda app: setattr(app, "hang", stuck))
        self.assertFalse(ok)
        self.assertIn("never returned to its original state", detail)
        self.assertFalse(report["cleaned"])
        self.assertEqual(guest.settings, {"remember-numlock-state": "false", "numlock-state": "false"})

    def test_a_remembered_num_lock_is_on_in_the_next_session(self):
        for on, remember, state in ((False, "false", "false"), (True, "true", "true")):
            with self.subTest(on=on):
                def prepare(guest):
                    guest.num_lock = on
                    guest.settings = {"remember-numlock-state": remember, "numlock-state": state}
                guest, (ok, detail), report = self.drive(gates.NumlockPersist, prepare=prepare)
                self.assertTrue(ok, detail)
                self.assertTrue(report["restarted"]["keyboard"]["num_lock"])
                self.assertEqual(guest.num_lock, on)
                self.assertEqual(guest.settings, {"remember-numlock-state": remember, "numlock-state": state})

    def test_each_num_lock_fault_fails_the_gate_and_restores_the_keys(self):
        for fault, message in (("numlock-not-saved", "never turned on and saved"),
                               ("numlock-not-restored", "not on in the session after the reboot"),
                               ("same-boot", "boot ID did not change")):
            with self.subTest(fault=fault):
                guest, (ok, detail), _ = self.drive(gates.NumlockPersist, fault)
                self.assertFalse(ok, detail)
                self.assertIn(message, detail)
                self.assertEqual(guest.settings, {"remember-numlock-state": "false", "numlock-state": "false"})


class Probe(unittest.TestCase):
    """The guest probe's actions for these gates."""

    def setUp(self):
        loader = importlib.machinery.SourceFileLoader("shortcut_probe", str(GUEST))
        self.probe = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.probe)
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        self.calls = []
        owner = types.SimpleNamespace(pw_dir=directory.name, pw_uid=os.getuid(), pw_gid=os.getgid())

        def call_user(*command, **_):
            self.calls.append(command)
            if command[:2] != ("gsettings", "get"):
                return ""
            if command[3] == "custom-keybindings":
                return "['/custom0/']"
            return {"name": "'tuna vm proof'", "command": "'/bin/true'",
                    "binding": "'<Control><Alt>y'"}.get(command[3], "false")
        state = self.home / "state.json"
        state.write_text(json.dumps({"focused_app_id": "org.gnome.Settings", "keyboard": {"num_lock": True}}))
        self.base = types.SimpleNamespace(OWNER=owner, SCENE=state, call_user=call_user,
                                          owned_processes=lambda name: [7] if name == "gsd-media-keys" else [])

    def test_the_fixture_command_counts_its_runs_and_is_removed(self):
        with mock.patch.object(self.probe, "shortcut_files", lambda base: (self.home / "probe", self.home / "ran")):
            self.probe.shortcut_fixture(self.base, "install")
            for _ in range(2):
                self.assertEqual(os.system(str(self.home / "probe")), 0)
            seen = self.probe.shortcut_observe(self.base)
            self.assertEqual((seen["ran"], seen["gsd_media_keys"]), (2, [7]))
            self.assertEqual(seen["shortcuts"], [{"path": "/custom0/", "name": "tuna vm proof",
                                                  "command": "/bin/true", "binding": "<Control><Alt>y"}])
            self.assertEqual(seen["keyboard"], {"num_lock": True})
            self.probe.shortcut_fixture(self.base, "remove")
            self.assertFalse((self.home / "probe").exists() or (self.home / "ran").exists())
        self.assertTrue(all(call[:2] == ("gsettings", "get") for call in self.calls))

    def test_the_fixture_command_is_the_one_the_gate_types(self):
        files = self.probe.shortcut_files(types.SimpleNamespace(
            OWNER=types.SimpleNamespace(pw_dir="/home/tuna-test")))
        self.assertEqual(str(files[0]), gates.COMMAND)

    def test_only_the_num_lock_keys_can_be_written(self):
        self.probe.numlock_set(self.base, "numlock-state", "true")
        self.assertEqual(self.calls[-1][:2], ("gsettings", "set"))
        for name, value in (("repeat", "true"), ("numlock-state", "maybe"), ("custom-keybindings", "[]")):
            with self.subTest(name=name, value=value), self.assertRaises(ValueError):
                self.probe.numlock_set(self.base, name, value)


if __name__ == "__main__":
    unittest.main()
