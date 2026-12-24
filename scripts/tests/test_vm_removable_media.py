"""V-REMOVABLE-MEDIA's drive against a scripted guest with one fault at a
time, its fixture image and the guest probe's udisks reading; no VM."""
import importlib.machinery
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import vm_removable_media as gate  # noqa: E402

DEFAULTS = {"automount": True, "autorun-never": False}
QTREE = "bus: xhci.0\n  type usb-bus\n  dev: usb-tablet\n"
BANNER = [440, 32, 400, 160]


class Guest:
    """QEMU, its guest agent and a session whose shell automounts as GNOME 51
    does, plus the faults the gate must catch. It is the Lane too."""

    def __init__(self, out, fault=None, user=None):
        self.out, self.fault, self.qmp = out, fault, self
        self.now, self.locked, self.pointer = 0.0, False, None
        self.user = {"automount": None, "autorun-never": None, **(user or {})}
        self.original = dict(self.user)
        self.nodes, self.device, self.serial, self.stick = {}, None, None, None
        self.plugged = 0.0
        self.banner = self.expanded = None
        self.windows, self.plugs, self.actions, self.saved, self.inputs = [], [], [], {}, []

    # time
    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    def setting(self, key):
        value = self.user[key]
        return DEFAULTS[key] if value is None else value

    # QEMU
    def cmd(self, command, **arguments):
        if command == "human-monitor-command":
            return QTREE
        if command == "blockdev-add":
            image = arguments["file"]["filename"]
            assert os.path.isabs(image) and arguments["driver"] == "raw", arguments
            self.nodes[arguments["node-name"]] = json.loads(Path(image).read_text())
        elif command == "device_add":
            assert self.device is None, "one stick at a time"
            assert (arguments["driver"], arguments["bus"], arguments["removable"]) == ("usb-storage", "xhci.0", True)
            assert arguments["serial"] not in [plug[0] for plug in self.plugs], "each plug has its own serial"
            self.device, self.serial = arguments["id"], arguments["serial"]
            self.stick = {**self.nodes[arguments["drive"]], "mounted": False}
            self.plugged = self.now
            self.plugs.append((self.serial, self.setting("automount"), self.setting("autorun-never"), self.locked))
            if self.fault == "never-appears":
                self.stick = None
                return
            if self.locked and self.fault != "mounts-while-locked":
                return
            if self.setting("automount") or self.fault == "ignores-automount":
                self.mount(notify=not self.setting("autorun-never") or self.fault == "ignores-autorun-never")
        elif command == "device_del":
            assert arguments["id"] == self.device, arguments
            assert not (self.stick and self.stick["mounted"]) or self.fault == "unmount-fails", "still mounted"
            if self.fault != "never-leaves":
                self.device = self.serial = self.stick = self.banner = None
        elif command == "blockdev-del":
            del self.nodes[arguments["node-name"]]
        else:
            raise AssertionError(command)

    def mount(self, notify):
        if self.fault in ("never-mounts", "not-automountable"):
            return
        self.stick["mounted"] = True
        if notify and self.fault != "no-notification":
            self.banner, self.expanded = f"“{self.stick['label']}” connected", False
        if self.fault == "opens-files" and self.setting("autorun-never"):
            self.windows.append(f"file:///run/media/tuna-test/{self.stick['label']}")

    def keys(self, *names):
        self.inputs.append(names)

    # the Lane
    def frame(self, name):
        self.saved[name] = {"banner": self.banner, "expanded": self.expanded}

    def save(self, name, value):
        self.saved[name] = json.loads(json.dumps(value))

    def tablet_move(self, x, y, stage):
        self.pointer = (x, y)
        if self.banner and BANNER[0] <= x < BANNER[0] + BANNER[2] and BANNER[1] <= y < BANNER[1] + BANNER[3]:
            self.expanded = True

    def tablet_click(self, x, y, stage):
        self.inputs.append(("click", x, y))
        if self.banner and self.expanded and (x, y) == (640, 162):
            self.banner = None
            if self.fault != "action-does-nothing":
                self.windows.append("file:///home/tuna-test" if self.fault == "opens-elsewhere"
                                    else f"file:///run/media/tuna-test/{self.stick['label']}")

    def app(self, action, *args, timeout=60):
        self.actions.append(action)
        self.now += 0.2
        if action == "gates-a11y":
            assert args == ("Notifications",), args
            if self.fault == "slow-tree" and not self.banner:
                self.now += 5
            if self.fault == "tree-unreadable":
                raise RuntimeError("gates-a11y: walk exceeded its bound")
            nodes = []
            if self.banner:
                nodes.append({"role": "label", "name": self.banner, "toplevel": "Notifications",
                              "extents": [60, 20, 200, 20]})
                if self.expanded and self.fault != "no-action":
                    nodes.append({"role": "push button", "name": "Open with Files", "toplevel": "Notifications",
                                  "extents": [100, 110, 200, 40]})
            return {"nodes": nodes, "scene": {"outputs": [{"rect": [0, 0, 1280, 800], "primary": True}],
                                              "layers": [{"namespace": "tuna-shell-banners", "rect": BANNER}]}}
        if action == "app-media-settings":
            before = dict(self.user)
            if self.fault != "settings-not-restored" or self.device or len(self.plugs) < 4:
                self.user.update(json.loads(args[0]))
            return {"before": before, "user": dict(self.user),
                    "values": {key: self.setting(key) for key in DEFAULTS}}
        if action == "app-media-state":
            stick = self.stick if args[0] == self.serial else None
            root = f"/run/media/tuna-test/{stick['label']}" if stick and stick["mounted"] else None
            wrong = self.fault == "unreadable"
            mounts = [root] if root else []
            # gvfs recomputes this when the volume changes and grants it only
            # within 5 s of the plug, so a late mount clears it.
            automountable = self.fault != "not-automountable" and not (root and self.now - self.plugged >= 5)
            return {"block": stick and {"device": "/dev/sda", "label": stick["label"], "mounts": mounts,
                                         "hint_auto": self.fault != "not-automountable"},
                    "mounts": mounts,
                    "content": stick["content"] if root and not wrong else None,
                    "volume": stick and {"name": stick["label"], "should_automount": automountable, "mount": root},
                    "files": {"windows": [*range(len(self.windows))], "locations": list(self.windows)},
                    "locked": self.locked}
        if action == "app-media-unmount":
            if self.fault == "unmount-fails":
                raise RuntimeError("app-media-unmount: target is busy")
            self.stick["mounted"] = False
            return {}
        if action == "app-media-files-close":
            self.windows.clear()
            return {}
        if action == "lock-session":
            self.locked = self.fault != "never-locks"
            return {}
        if action == "unlock-session":
            self.locked = False
            if self.stick and not self.stick["mounted"] and self.setting("automount"):
                self.mount(notify=self.fault == "autoruns-after-unlock")
            return {}
        raise AssertionError(action)


def fake_image(_scratch, label, content):
    """An `image` the scripted QEMU can read: the FAT tools need not be here."""
    path = Path(_scratch, f"{label}.raw")
    path.write_text(json.dumps({"label": label, "content": content}))
    return str(path)


class Drive(unittest.TestCase):
    def drive(self, fault=None, user=None, image=fake_image):
        with tempfile.TemporaryDirectory() as out:
            guest = Guest(out, fault, user)
            with mock.patch.object(gate, "time", guest), mock.patch.object(gate, "stick_image", image):
                failures = gate.run(guest)
            self.assertFalse(Path(out, ".scratch", "removable-media").exists(), "the images are removed")
        self.assertFalse(guest.locked, "the session is left unlocked")
        self.assertEqual(guest.windows, [], "Files is left closed")
        if fault != "never-leaves":
            self.assertIsNone(guest.device, "no stick is left plugged in")
        if fault != "settings-not-restored":
            self.assertEqual(guest.user, guest.original)
        return failures, guest

    def fails(self, fault, text, case):
        failures, guest = self.drive(fault)
        self.assertTrue(any(failure.startswith(case) and text in failure for failure in failures), failures)
        return failures, guest

    def test_the_good_run_passes_with_each_case_fresh(self):
        failures, guest = self.drive()
        self.assertEqual(failures, [])
        self.assertEqual([plug[1:] for plug in guest.plugs],
                         [(True, False, False), (True, True, False), (False, False, False), (True, False, True)])
        for case in ("ask", "autorun-never", "automount-off", "locked"):
            saved = guest.saved[f"removable-media-{case}.json"]
            self.assertEqual(saved["failures"], [])
            self.assertTrue(saved["states"])
        # The screenshot shows the expanded notification, not what follows it.
        self.assertEqual(guest.saved["removable-media-notification.png"], {"banner": "“STICK1” connected",
                                                                           "expanded": True})
        self.assertIn(("click", 640, 162), guest.inputs)
        self.assertEqual(guest.nodes, {})

    def test_the_users_own_settings_come_back(self):
        failures, guest = self.drive(user={"automount": False, "autorun-never": True})
        self.assertEqual(failures, [])
        self.assertEqual(guest.user, {"automount": False, "autorun-never": True})

    def test_a_stick_that_is_not_mounted_fails(self):
        failures, _ = self.fails("never-mounts", "never mounted", "ask")
        self.assertTrue(any(failure.startswith("autorun-never") for failure in failures))
        self.assertTrue(any(failure.startswith("locked") for failure in failures))

    def test_a_stick_the_guest_never_sees_fails_the_negative_control(self):
        self.fails("never-appears", "never appeared", "automount-off")

    def test_a_stick_nothing_would_automount_fails_the_negative_control_too(self):
        """ext4 sticks did this: e2fsprogs' udev rule has udisks and gvfs say
        not to automount them, and the shell obeys."""
        failures, _ = self.fails("not-automountable", "never mounted", "ask")
        for case in ("automount-off", "locked"):
            failure, = [failure for failure in failures if failure.startswith(case)]
            for text in ("never appeared", "automountable", "'hint_auto': False", "'should_automount': False"):
                self.assertIn(text, failure)

    def test_an_unreadable_file_fails(self):
        self.fails("unreadable", "never mounted", "ask")

    def test_a_missing_notification_or_action_fails(self):
        self.fails("no-notification", "no “STICK1” connected notification", "ask")
        self.fails("no-action", "Open with Files", "ask")

    def test_an_action_that_opens_no_window_on_the_mount_fails(self):
        self.fails("action-does-nothing", "no Files window", "ask")
        self.fails("opens-elsewhere", "no Files window", "ask")

    def test_autorun_under_autorun_never_fails(self):
        failures, _ = self.fails("ignores-autorun-never", "notification", "autorun-never")
        self.assertEqual(len(failures), 1)
        failures, _ = self.fails("opens-files", "Files window", "autorun-never")
        self.assertEqual(len(failures), 1)

    def test_a_mount_with_automount_off_fails(self):
        failures, _ = self.fails("ignores-automount", "mounted", "automount-off")
        self.assertEqual(len(failures), 1)

    def test_a_mount_while_locked_fails(self):
        failures, guest = self.fails("mounts-while-locked", "while the session was locked", "locked")
        self.assertEqual(len(failures), 1)

    def test_a_session_that_never_locks_fails(self):
        self.fails("never-locks", "never locked", "locked")

    def test_a_notification_after_unlock_fails(self):
        failures, _ = self.fails("autoruns-after-unlock", "notification", "locked")
        self.assertEqual(len(failures), 1)

    def test_an_unreadable_tree_is_not_an_absent_notification(self):
        self.fails("tree-unreadable", "could not be read", "autorun-never")
        self.fails("tree-unreadable", "could not be read", "locked")

    def test_a_slow_guest_gets_the_time_for_enough_readings(self):
        failures, guest = self.drive("slow-tree")
        self.assertEqual(failures, [])

    def test_failed_cleanup_is_reported_and_stops_the_gate(self):
        _, guest = self.fails("unmount-fails", "cleanup: ", "ask")
        self.assertEqual(len(guest.plugs), 1)
        _, guest = self.fails("never-leaves", "did not leave the guest", "ask")
        self.assertEqual(len(guest.plugs), 1)
        self.fails("settings-not-restored", "not restored", "cleanup")

    def test_a_missing_tool_fails_every_case_by_name(self):
        def missing(*_):
            raise RuntimeError("mkfs.vfat (dosfstools) is not installed on the host")
        failures, guest = self.drive(image=missing)
        self.assertEqual(guest.plugs, [])
        self.assertEqual(len(failures), 4)
        self.assertTrue(all("mkfs.vfat" in failure for failure in failures))


class Image(unittest.TestCase):
    TOOLS = {"mkfs.vfat": "dosfstools", "mcopy": "mtools"}

    def build(self, missing=None, failing=None):
        """stick_image with stand-in tools: the image and what each was given."""
        calls = []

        def which(name, path):
            self.assertTrue(path.endswith(":/usr/sbin:/sbin"), path)
            return None if name == missing else f"/tools/{name}"

        def run(argv, **options):
            name = Path(argv[0]).name
            image = argv[argv.index("-i") + 1] if name == "mcopy" else argv[-1]
            calls.append(SimpleNamespace(name=name, argv=argv, image=image, size=os.path.getsize(image),
                                         env=options.get("env"),
                                         text=Path(argv[-2]).read_text() if name == "mcopy" else None))
            failed = name == failing
            return subprocess.CompletedProcess(argv, int(failed), "", f"{name}: no space\n" if failed else "")
        with tempfile.TemporaryDirectory() as scratch, mock.patch.object(gate.shutil, "which", which), \
                mock.patch.object(gate.subprocess, "run", run):
            return gate.stick_image(scratch, "STICK9", "hello\n"), calls

    def test_the_image_is_formatted_then_given_the_file(self):
        image, calls = self.build()
        mkfs, mcopy = calls
        self.assertEqual(mkfs.argv, ["/tools/mkfs.vfat", "-n", "STICK9", image])
        self.assertEqual(mcopy.argv[:3] + mcopy.argv[4:], ["/tools/mcopy", "-i", image, f"::{gate.FILE}"])
        self.assertEqual(mcopy.text, "hello\n")
        self.assertEqual(mcopy.env["MTOOLS_SKIP_CHECK"], "1")
        self.assertEqual((mkfs.size, mcopy.size), (32 << 20, 32 << 20))

    def test_a_missing_tool_is_an_error_naming_it_and_its_package(self):
        for tool, package in self.TOOLS.items():
            with self.subTest(tool), self.assertRaisesRegex(gate.MediaError,
                                                            rf"{re.escape(tool)} \({package}\) is not installed"):
                self.build(missing=tool)

    def test_a_failing_tool_is_an_error_with_its_stderr(self):
        for tool in self.TOOLS:
            with self.subTest(tool), self.assertRaisesRegex(gate.MediaError,
                                                            rf"{re.escape(tool)} failed: .*no space"):
                self.build(failing=tool)

    def test_the_lane_installs_the_tools(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        job = workflow[workflow.index("\n  marlin-vm:\n"):]
        install = next(line for line in job.splitlines() if "install -y" in line and "qemu-system-x86" in line)
        self.assertLessEqual({"ovmf", *self.TOOLS.values()}, set(install.split()))


def probe():
    """The guest's root probe, imported without its fixture account."""
    path = str(ROOT / "packaging/marlin/vm-lane/tuna-vm-app-integration")
    loader = importlib.machinery.SourceFileLoader("tuna_vm_app_integration", path)
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    owner = SimpleNamespace(pw_name="tuna-test", pw_uid=1000, pw_gid=1000, pw_dir="/home/tuna-test")
    with mock.patch("pwd.getpwnam", return_value=owner):
        loader.exec_module(module)
    return module


class Probe(unittest.TestCase):
    def setUp(self):
        self.probe = probe()

    @staticmethod
    def objects():
        def path(text):
            return list(text.encode() + b"\0")

        def block(device, drive, label, mounts=(), filesystem=True):
            value = {"org.freedesktop.UDisks2.Block": {"Device": path(device), "Drive": drive, "IdLabel": label,
                                                       "HintAuto": True, "HintSystem": False}}
            if filesystem:
                value["org.freedesktop.UDisks2.Filesystem"] = {"MountPoints": [path(m) for m in mounts]}
            return value
        drives = "/org/freedesktop/UDisks2/drives/"
        return {drives + "stick": {"org.freedesktop.UDisks2.Drive": {"Serial": "TUNAMEDIA1", "ConnectionBus": "usb",
                                                                      "Removable": True}},
                drives + "disk": {"org.freedesktop.UDisks2.Drive": {"Serial": "", "ConnectionBus": "",
                                                                     "Removable": False}},
                "/b/vda": block("/dev/vda", drives + "disk", "root", ["/"]),
                "/b/loop0": block("/dev/loop0", "/", "", filesystem=False),
                "/b/sda": block("/dev/sda", drives + "stick", "STICK1", ["/run/media/tuna-test/STICK1"])}

    def test_the_stick_is_found_by_its_drives_serial(self):
        self.assertEqual(self.probe.media_block(self.objects(), "TUNAMEDIA1"),
                         {"device": "/dev/sda", "label": "STICK1", "mounts": ["/run/media/tuna-test/STICK1"],
                          "hint_auto": True, "hint_system": False, "connection_bus": "usb", "removable": True})
        self.assertIsNone(self.probe.media_block(self.objects(), "TUNAMEDIA2"))

    def test_the_mount_table_is_read_by_device_number(self):
        table = ("36 1 254:2 / / rw - ext4 /dev/vda2 rw\n"
                 "90 36 8:0 / /run/media/tuna-test/MY\\040STICK rw,nosuid shared:9 - ext4 /dev/sda rw\n")
        self.assertEqual(self.probe.mount_points(table, 8, 0), ["/run/media/tuna-test/MY STICK"])
        self.assertEqual(self.probe.mount_points(table, 8, 16), [])

    def test_only_the_gates_own_serials_and_settings_are_accepted(self):
        for action, argument in (("state", "x; id"), ("unmount", "28754"), ("settings", '{"autorun-x": true}'),
                                 ("settings", '{"automount": "yes"}'), ("mount", "TUNAMEDIA1")):
            with self.subTest(action=action, argument=argument), self.assertRaises(ValueError):
                self.probe.media(action, argument)

    def test_the_gate_never_mounts_for_the_shell(self):
        for path in ("scripts/lib/vm_removable_media.py", "packaging/marlin/vm-lane/tuna-vm-app-integration"):
            text = (ROOT / path).read_text()
            for forbidden in ('"udisksctl", "mount"', '"gio", "mount"', "UDISKS_AUTO", "UDISKS_SYSTEM"):
                self.assertNotIn(forbidden, text, path)


if __name__ == "__main__":
    unittest.main()
