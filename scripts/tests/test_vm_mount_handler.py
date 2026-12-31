"""V-MOUNT-HANDLER's drive against a scripted guest with one fault at a time,
and the guest probe's own readings; no VM."""
import re
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts/lib"), str(ROOT / "scripts/tests")]
import vm_mount_handler as gate  # noqa: E402
import vm_removable_media as media  # noqa: E402
from test_vm_removable_media import Guest as MediaGuest, fake_image, probe  # noqa: E402

SCREEN = [0, 0, 1280, 800]
CANCEL = [660, 460, 120, 40]
LSOF = {"tool": "lsof", "path": "/usr/bin/lsof"}


class Guest(MediaGuest):
    """The scripted QEMU guest, with an app that unmounts through GTK, an app
    that holds the stick, and the shell's dialog between them."""

    def __init__(self, out, fault=None, tool=LSOF):
        super().__init__(out, fault)
        self.tool = tool
        self.holder = self.caller = self.result = None
        self.dialog, self.windows_of_caller, self.asks, self.freed = False, 0, 0, None

    def settle(self):
        """gvfs's retry after the holder has gone."""
        if (self.caller and self.result is None and self.holder is None and self.freed is not None
                and self.now - self.freed >= 2 and self.fault != "never-completes"):
            self.stick["mounted"] = False
            self.result = {"unmounted": True, "error": None, "handled": False}

    def tablet_click(self, x, y, stage):
        self.inputs.append(("click", x, y))
        assert stage == SCREEN[2:], stage
        if self.dialog and (x, y) == (720, 480) and self.fault != "cancel-ignored":
            self.dialog = self.fault == "stays-after-cancel"
            self.result = {"unmounted": False, "error": "g-io-error-quark 30: GMountOperation aborted",
                           "handled": self.fault != "unhandled"}
            if self.fault == "unmounted-despite-cancel":
                self.stick["mounted"] = False

    def frame(self, name):
        self.saved[name] = {"dialog": self.dialog, "asks": self.asks}

    def tree(self):
        nodes = []
        if self.dialog:
            def node(role, name, extents):
                nodes.append({"role": role, "name": name, "toplevel": "Volume is busy", "extents": extents})
            node("frame", "Volume is busy", SCREEN)
            node("label", "Volume is busy", [500, 300, 280, 30])
            if self.tool["path"] and self.fault != "not-listed" and self.holder:
                node("label", "Tuna VM stick holder", [560, 380, 200, 20])
            node("push button", "Cancel", CANCEL)
            node("push button", "Unmount Anyway", [500, 460, 120, 40])
        layers = [{"namespace": "tuna-mount-operation", "rect": SCREEN}] if self.dialog else []
        return {"nodes": nodes, "scene": {"outputs": [{"rect": SCREEN, "primary": True}], "layers": layers}}

    def app(self, action, *args, timeout=60):
        if action == "gates-a11y" and args == ("Volume is busy",):
            self.now += 0.2
            self.settle()
            if self.fault == "tree-unreadable" and self.asks and not self.dialog:
                raise RuntimeError("gates-a11y: walk exceeded its bound")
            return self.tree()
        name = action.removeprefix("app-media-")
        if name not in ("busy-tool", "holder-start", "holder-stop", "caller-start", "caller-state", "caller-stop"):
            value = super().app(action, *args, timeout=timeout)
            self.settle()
            return value
        self.actions.append(action)
        self.now += 0.2
        if name == "busy-tool":
            return self.tool
        if name == "holder-start":
            assert args[0] == self.serial and self.stick["mounted"], args
            self.holder = args[1]
            return {"pids": [77]}
        if name == "holder-stop":
            assert args == (self.holder,), args
            if self.fault == "holder-stays":
                raise RuntimeError("app-media-holder-stop: the holder did not exit")
            self.holder, self.freed = None, self.now
            return {}
        if name == "caller-start":
            assert args[0] == self.serial and self.caller is None, args
            self.caller, self.result = args[1], None
            self.asks += 1
            if self.fault == "own-dialog":
                self.windows_of_caller = 1
            elif self.fault == "refused":
                self.result = {"unmounted": False, "error": "26: No such interface", "handled": False}
            else:
                self.dialog = self.fault != "no-dialog"
            return {}
        assert args == (self.caller,), args
        if name == "caller-state":
            self.settle()
            return {"pid": 88, "windows": self.windows_of_caller, "result": self.result, "alive": True}
        self.caller, self.windows_of_caller = None, 0
        if self.fault != "left-open":
            self.dialog = False  # its caller left the bus
        return {}


class Drive(unittest.TestCase):
    def drive(self, fault=None, tool=LSOF):
        with tempfile.TemporaryDirectory() as out:
            guest = Guest(out, fault, tool)
            with mock.patch.object(gate, "time", guest), mock.patch.object(media, "time", guest), \
                    mock.patch.object(media, "stick_image", fake_image):
                failures = gate.run(guest)
        self.assertIsNone(guest.caller, "the app is stopped")
        self.assertEqual(guest.user, guest.original)
        if fault != "holder-stays":
            self.assertIsNone(guest.holder, "the holder is stopped")
        if fault != "never-leaves":
            self.assertIsNone(guest.device, "no stick is left plugged in")
        self.assertIn("mount-handler-busy.json", guest.saved, "evidence on every path")
        return failures, guest

    def fails(self, fault, text, **options):
        failures, guest = self.drive(fault, **options)
        self.assertTrue(any(text in failure for failure in failures), failures)
        return failures, guest

    def test_the_good_run_passes(self):
        failures, guest = self.drive()
        self.assertEqual(failures, [])
        self.assertEqual(guest.asks, 2)
        self.assertEqual(guest.saved["mount-handler-dialog.png"], {"dialog": True, "asks": 1})
        # One answer in all: the release is not answered.
        self.assertEqual([event for event in guest.inputs if event[0] == "click"], [("click", 720, 480)])
        saved = guest.saved["mount-handler-busy.json"]
        self.assertTrue(saved["cancelled"]["handled"])
        self.assertTrue(saved["released"]["unmounted"])
        self.assertTrue(saved["open_until_app_exit"])
        # Automount on and no banner in the way; not a stick of the gate before.
        self.assertEqual(guest.plugs, [("TUNAMEDIA11", True, True, False)])

    def test_no_dialog_fails(self):
        self.fails("no-dialog", "the shell showed no 'Volume is busy' dialog")

    def test_an_unmount_that_ends_without_the_dialog_fails_with_its_error(self):
        self.fails("refused", "No such interface")

    def test_a_dialog_that_is_not_the_shells_fails(self):
        self.fails("own-dialog", "a dialog of its own")

    def test_a_holder_not_listed_fails_and_the_rest_still_runs(self):
        failures, guest = self.fails("not-listed", "does not list 'Tuna VM stick holder'")
        self.assertEqual(len(failures), 1)
        self.assertEqual(guest.asks, 2)

    def test_a_missing_listing_tool_fails_by_its_name(self):
        failures, guest = self.fails(None, "lsof, which is not installed on the image",
                                     tool={"tool": "lsof", "path": None})
        self.assertEqual(len(failures), 1)
        self.assertEqual(guest.asks, 2)

    def test_a_cancel_that_does_not_cancel_fails(self):
        self.fails("cancel-ignored", "never ended")
        self.fails("unhandled", "did not end the unmount as the user's answer")
        self.fails("stays-after-cancel", "still open after Cancel")

    def test_a_stick_unmounted_despite_cancel_fails(self):
        self.fails("unmounted-despite-cancel", "did not stay mounted after Cancel")

    def test_a_dialog_left_open_after_the_release_fails(self):
        # Cancel closes it; only the release leaves it.
        failures, guest = self.fails("left-open", "still open after the release")
        self.assertIn(("esc",), guest.inputs)
        self.assertTrue(any("cleanup: " in failure for failure in failures))

    def test_an_unreadable_tree_is_not_a_closed_dialog(self):
        self.fails("tree-unreadable", "could not be read")

    def test_an_unmount_that_never_completes_fails(self):
        self.fails("never-completes", "never completed after the holder exited")

    def test_failed_cleanup_fails(self):
        self.fails("holder-stays", "cleanup: holder: ")
        self.fails("never-leaves", "cleanup: STICK11 did not leave the guest")


class Probe(unittest.TestCase):
    def setUp(self):
        self.probe = probe()

    def test_gvfs_says_which_program_lists_the_processes(self):
        self.assertEqual(self.probe.busy_command(b'\0lsof -t "%s"\0lsof(1) failed\0'), "lsof")
        self.assertEqual(self.probe.busy_command(b'\0fuser -m "%s"\0'), "fuser")
        self.assertIsNone(self.probe.busy_command(b"\0umount %s %s\0"))

    def test_only_the_gates_own_serials_and_keys_are_accepted(self):
        key = "0123456789abcdef"
        for action, *arguments in (("holder-start", "sda", key), ("holder-start", "TUNAMEDIA11", "../x"),
                                   ("caller-start", "TUNAMEDIA11", "x"), ("caller-stop", "1"),
                                   ("caller-state", ""), ("holder-stop", "*"), ("busy-tool", key)):
            with self.subTest(action=action, arguments=arguments), self.assertRaises(ValueError):
                self.probe.media(action, *arguments)

    def test_the_holder_is_named_as_the_gate_expects(self):
        self.assertEqual(self.probe.HOLDER_NAME, gate.HOLDER)

    def test_the_image_installs_the_program_gvfs_lists_with(self):
        """Arch's gvfs runs lsof; the base image may lack it. Both install
        branches, so the pinned perf build matches the preview."""
        text = (ROOT / "packaging/marlin/Containerfile").read_text()
        installs = re.findall(r"pacman -S(?:yu)? --needed --noconfirm ([^;\\&]+)", text)
        self.assertEqual(len(installs), 2)
        for packages in installs:
            self.assertIn("lsof", packages.split())

    def test_the_image_installs_malcontent_for_settings_apps(self):
        """GNOME Settings is built with libmalcontent; without the malcontent
        package its Apps panel lists no app. Both install branches."""
        text = (ROOT / "packaging/marlin/Containerfile").read_text()
        installs = re.findall(r"pacman -S(?:yu)? --needed --noconfirm ([^;\\&]+)", text)
        self.assertEqual(len(installs), 2)
        for packages in installs:
            self.assertIn("malcontent", packages.split())

    def test_only_gtk_speaks_to_the_handler(self):
        """And no test layer brings the listing program the image may lack."""
        text = (ROOT / "packaging/marlin/vm-lane/tuna-vm-app-integration").read_text()
        for forbidden in ("MountOperationHandler", "ShowProcesses"):
            self.assertNotIn(forbidden, text)
        for layer in ("Containerfile", "Containerfile.published"):
            self.assertNotRegex((ROOT / "packaging/marlin/vm-lane" / layer).read_text(), r"\b(lsof|psmisc)\b")

    def test_every_direct_caller_uses_the_interface_the_shell_exports(self):
        """The interface is org.Gtk, the bus name org.gtk; the old spelling
        gets "No such interface" from the shell."""
        shell = (ROOT / "crates/shell-common/src/mount_handler.rs").read_text()
        self.assertIn('<interface name="org.Gtk.MountOperationHandler">', shell)
        stress = (ROOT / "scripts/tuna-stress").read_text()
        called = re.findall(r'"([\w.]+)",\s*"(?:AskPassword|AskQuestion|ShowProcesses|Close)"', stress)
        self.assertEqual(called, ["org.Gtk.MountOperationHandler"] * 3)
        client = (ROOT / "scripts/lib/tuna-mount-handler-client.py").read_text()
        self.assertIn('INTERFACE = "org.Gtk.MountOperationHandler"', client)


if __name__ == "__main__":
    unittest.main()
