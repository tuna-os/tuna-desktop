"""V-ENCRYPTED-MEDIA's drive against a scripted guest with one fault at a time,
its LUKS2 image and the guest probe's udisks reading; no VM."""
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts/lib"), str(ROOT / "scripts/tests")]
import vm_encrypted_media as gate  # noqa: E402
import vm_removable_media as media  # noqa: E402
import vm_shell_gates  # noqa: E402
from test_vm_removable_media import Guest as MediaGuest, fake_image, probe  # noqa: E402

SCREEN = [0, 0, 1280, 800]
CANCEL, UNLOCK = [500, 460, 120, 40], [660, 460, 120, 40]
TITLE = "Authentication Required"


class Guest(MediaGuest):
    """The scripted QEMU guest, with a locked stick and the shell's passphrase
    dialog between it and the mount."""

    def __init__(self, out, fault=None):
        super().__init__(out, fault)
        self.secrets = {}
        self.dialog, self.retry, self.unlocked, self.typed, self.answers = False, False, False, "", []

    def encrypt(self, image, passphrase):
        self.secrets[image] = passphrase

    def cmd(self, command, **arguments):
        if command == "blockdev-add":
            self.pending = self.secrets[arguments["file"]["filename"]]
        if command == "device_add":
            assert self.device is None, "one stick at a time"
            self.device, self.serial = arguments["id"], arguments["serial"]
            self.stick = {**self.nodes[arguments["drive"]], "mounted": False}
            self.secret, self.unlocked, self.retry, self.typed = self.pending, False, False, ""
            self.plugged = self.now
            self.plugs.append((self.serial, self.setting("automount"), self.setting("autorun-never"), self.locked))
            self.dialog = self.fault != "no-dialog"
            if self.fault == "mounts-without-passphrase":
                self.unlocked = self.stick["mounted"] = True
                self.dialog = False
            return None
        if command == "device_del":
            assert not self.unlocked or self.fault in ("lock-fails", "unmount-fails"), "still unlocked"
            self.dialog = False
        return super().cmd(command, **arguments)

    def keys(self, *names):
        super().keys(*names)
        if not self.dialog:
            return
        if names == ("esc",):
            self.dialog = False
        elif names != ("ctrl",):
            self.typed += names[-1]

    def tablet_click(self, x, y, stage):
        self.inputs.append(("click", x, y))
        assert stage == SCREEN[2:], stage
        if not self.dialog:
            return
        if (x, y) == (720, 480):
            answer, self.typed = self.typed, ""
            self.answers.append(answer == self.secret)
            if answer != self.secret:
                if self.fault == "wrong-unlocks":
                    self.open()
                elif self.fault == "new-dialog-on-retry":
                    self.retry = False
                elif self.fault == "gives-up-on-wrong":
                    self.dialog = False
                else:
                    self.retry = True
            elif self.fault != "right-rejected":
                self.open()
        elif (x, y) == (560, 480) and not (self.fault or "").startswith("cancel-ignored"):
            self.dialog = False
            if self.fault == "unlocks-despite-cancel":
                self.unlocked = True

    def open(self):
        self.unlocked = self.stick["mounted"] = True
        self.dialog = self.fault == "stays-after-unlock"

    def frame(self, name):
        if self.fault == "cancel-ignored-no-frame" and name.endswith("-failure.png"):
            raise RuntimeError("screendump failed")
        self.saved[name] = {"dialog": self.dialog}

    def tree(self):
        nodes = []
        if self.dialog:
            def node(role, name, extents):
                nodes.append({"role": role, "name": name, "toplevel": TITLE, "extents": extents})
            node("frame", TITLE, SCREEN)
            node("label", TITLE, [500, 300, 280, 30])
            if self.fault != "no-cancel-button":
                node("push button", "Cancel", CANCEL)
            node("push button", "Unlock", UNLOCK)
            if self.retry:
                node("label", "Sorry, that didn’t work. Please try again.", [500, 420, 280, 20])
        layers = [{"namespace": "tuna-mount-operation", "rect": SCREEN}] if self.dialog else []
        return {"nodes": nodes, "scene": {"outputs": [{"rect": SCREEN, "primary": True}], "layers": layers}}

    def app(self, action, *args, timeout=60):
        if action == "gates-a11y" and args == (TITLE,):
            self.now += 0.2
            return self.tree()
        if action == "app-media-lock":
            self.actions.append(action)
            assert args == (self.serial,), args
            if self.fault == "lock-fails" or self.stick["mounted"]:
                raise RuntimeError("app-media-lock: device busy")
            self.unlocked = False
            return {}
        value = super().app(action, *args, timeout=timeout)
        if action == "app-media-state":
            mine = bool(self.stick) and args[0] == self.serial
            value["crypto"] = {"device": "/dev/sda", "unlocked": self.unlocked} if mine else None
            if mine and not self.unlocked:
                value["block"] = None
        return value


class Drive(unittest.TestCase):
    def drive(self, fault=None):
        with tempfile.TemporaryDirectory() as out:
            guest = Guest(out, fault)
            with mock.patch.object(gate, "time", guest), mock.patch.object(media, "time", guest), \
                    mock.patch.object(media, "stick_image", fake_image), \
                    mock.patch.object(gate, "encrypt", guest.encrypt):
                failures = gate.run(guest)
            self.assertFalse(Path(out, ".scratch", "encrypted-media").exists(), "the images are removed")
        self.assertEqual(guest.user, guest.original)
        self.assertIsNone(guest.device, "no stick is left plugged in")
        self.assertIn("encrypted-media-unlock.json", guest.saved, "evidence on every path")
        return failures, guest

    def fails(self, fault, text, case="unlock"):
        failures, guest = self.drive(fault)
        self.assertTrue(any(failure.startswith(case) and text in failure for failure in failures), failures)
        return failures, guest

    def test_the_good_run_passes(self):
        failures, guest = self.drive()
        self.assertEqual(failures, [])
        # Automount on and no banner in the way; two fresh sticks of its own.
        self.assertEqual(guest.plugs, [("TUNAMEDIA21", True, True, False), ("TUNAMEDIA22", True, True, False)])
        self.assertEqual(guest.answers, [False, True])
        self.assertIn("app-media-lock", guest.actions)
        self.assertEqual(guest.saved["encrypted-media-dialog.png"], {"dialog": True})
        self.assertEqual(len(set(guest.secrets.values())), 1, "one passphrase a run")
        self.assertNotIn(next(iter(guest.secrets.values())), repr(guest.saved))

    def test_each_run_has_its_own_passphrase(self):
        first, second = self.drive()[1], self.drive()[1]
        self.assertNotEqual(set(first.secrets.values()), set(second.secrets.values()))

    def test_no_dialog_fails(self):
        self.fails("no-dialog", "no 'Authentication Required' dialog")

    def test_a_stick_mounted_without_a_passphrase_fails(self):
        self.fails("mounts-without-passphrase", "no 'Authentication Required' dialog")

    def test_a_wrong_passphrase_that_unlocks_fails(self):
        self.fails("wrong-unlocks", "did not stay locked and unmounted after a wrong passphrase")

    def test_a_wrong_passphrase_must_be_asked_again_in_the_same_dialog(self):
        self.fails("new-dialog-on-retry", "did not ask again")
        self.fails("gives-up-on-wrong", "did not ask again")

    def test_a_right_passphrase_that_does_not_mount_fails(self):
        self.fails("right-rejected", "was never mounted")

    def test_a_dialog_left_open_after_the_unlock_fails(self):
        self.fails("stays-after-unlock", "still open after the unlock")

    def test_a_cancel_that_does_not_cancel_fails(self):
        self.fails("cancel-ignored", "still open after Cancel", "cancel")
        self.fails("unlocks-despite-cancel", "did not stay locked", "cancel")

    def test_a_failed_case_keeps_what_the_screen_showed_and_where_it_clicked(self):
        _, guest = self.fails("cancel-ignored", "still open after Cancel", "cancel")
        evidence = guest.saved["encrypted-media-cancel.json"]
        self.assertEqual(evidence["clicked"], [["Cancel", [560, 480]]])
        # Taken before the cleanup's Escape closed the dialog.
        self.assertIn("Cancel", [node["name"] for node in evidence["failed"]["nodes"]])
        self.assertEqual(guest.saved["encrypted-media-cancel-failure.png"], {"dialog": True})
        self.assertNotIn(next(iter(guest.secrets.values())), repr(guest.saved))

    def test_a_button_that_cannot_be_clicked_keeps_the_screen_too(self):
        _, guest = self.fails("no-cancel-button", "no 'Cancel' control", "cancel")
        evidence = guest.saved["encrypted-media-cancel.json"]
        self.assertEqual(evidence["clicked"], [])
        self.assertIn("Unlock", [node["name"] for node in evidence["failed"]["nodes"]])
        self.assertEqual(guest.saved["encrypted-media-cancel-failure.png"], {"dialog": True})

    def test_a_frame_that_cannot_be_taken_does_not_hide_the_failure(self):
        _, guest = self.fails("cancel-ignored-no-frame", "still open after Cancel", "cancel")
        self.assertEqual(guest.saved["encrypted-media-cancel.json"]["frame_error"], "screendump failed")

    def test_failed_cleanup_fails(self):
        self.fails("lock-fails", "cleanup: app-media-lock: device busy")
        self.fails("unmount-fails", "cleanup: app-media-unmount")


class Image(unittest.TestCase):
    def test_the_dialog_strings_are_the_shells(self):
        shell = (ROOT / "crates/shell-gtk/src/mount_operation.rs").read_text()
        rules = (ROOT / "crates/shell-common/src/mount_rules.rs").read_text()
        self.assertIn(f'const RETRY: &str = "{gate.RETRY}";', rules)
        self.assertIn("self.error.set_label(RETRY)", shell)
        for button in (gate.UNLOCK, gate.CANCEL):
            self.assertIn(f'dialog_button("{button}")', shell)
        self.assertEqual(vm_shell_gates.FRAME_LAYERS[gate.DIALOG], gate.LAYER)

    @unittest.skipUnless(all(shutil.which(tool, path=os.environ.get("PATH", os.defpath) + ":/usr/sbin:/sbin")
                             for tool in ("cryptsetup", "mkfs.vfat", "mcopy")), "needs the FAT tools and cryptsetup")
    def test_the_image_is_luks2_and_built_without_root(self):
        with tempfile.TemporaryDirectory() as scratch:
            image = media.stick_image(scratch, "STICK21", "secret content\n")
            gate.encrypt(image, "0123abcd")
            data = Path(image).read_bytes()
            self.assertEqual(data[:8], b"LUKS\xba\xbe\x00\x02")
            self.assertNotIn(b"secret content", data)
            self.assertEqual(len(data), media.IMAGE_BYTES + gate.RESERVED_BYTES)
            self.assertFalse(Path(f"{image}.key").exists())


class Probe(unittest.TestCase):
    def setUp(self):
        self.probe = probe()

    def objects(self, unlocked):
        udisks = "org.freedesktop.UDisks2."
        objects = {
            "/drive": {udisks + "Drive": {"Serial": "TUNAMEDIA21", "ConnectionBus": "usb", "Removable": True}},
            "/sda": {udisks + "Block": {"Drive": "/drive", "Device": b"/dev/sda\0", "IdType": "crypto_LUKS",
                                        "IdLabel": "", "CryptoBackingDevice": "/"}},
        }
        if unlocked:
            objects["/dm"] = {
                udisks + "Block": {"Drive": "/", "Device": b"/dev/dm-0\0", "IdType": "vfat", "IdLabel": "STICK21",
                                   "CryptoBackingDevice": "/sda", "HintAuto": True, "HintSystem": False},
                udisks + "Filesystem": {"MountPoints": [b"/run/media/tuna-test/STICK21\0"]}}
        return objects

    def test_a_cleartext_filesystem_is_found_through_its_backing_device(self):
        block = self.probe.media_block(self.objects(True), "TUNAMEDIA21")
        self.assertEqual((block["device"], block["label"], block["connection_bus"]), ("/dev/dm-0", "STICK21", "usb"))
        self.assertEqual(self.probe.media_crypto(self.objects(True), "TUNAMEDIA21"),
                         {"device": "/dev/sda", "unlocked": True})

    def test_a_locked_stick_has_no_filesystem(self):
        self.assertIsNone(self.probe.media_block(self.objects(False), "TUNAMEDIA21"))
        self.assertEqual(self.probe.media_crypto(self.objects(False), "TUNAMEDIA21"),
                         {"device": "/dev/sda", "unlocked": False})

    def test_another_drives_volume_is_not_the_sticks(self):
        self.assertIsNone(self.probe.media_block(self.objects(True), "TUNAMEDIA22"))
        self.assertIsNone(self.probe.media_crypto(self.objects(True), "TUNAMEDIA22"))

    def test_only_the_gates_own_serials_are_locked(self):
        with self.assertRaises(ValueError):
            self.probe.media("lock", "sda")


if __name__ == "__main__":
    unittest.main()
