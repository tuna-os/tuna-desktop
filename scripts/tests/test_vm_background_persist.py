"""Harness logic of V-BACKGROUND-PERSIST (P-ST-08, #360).

A fake guest, clock and framebuffer only: no reboot and no pixels of Tuna's;
the marlin-vm lane proves the gate.
"""
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts" / "lib"), str(Path(__file__).parent)]

import vm_background_persist as persist  # noqa: E402
import vm_desktop_gates as gates  # noqa: E402
from test_vm_desktop_gates import PictureDesktop, load_guest  # noqa: E402

KEY = "ab" * 16


class PersistDesktop(PictureDesktop):
    """The guest across a reboot: its keys and files stay, its compositor
    does not."""

    def __init__(self, now, quirk=None):
        super().__init__(now, quirk)
        self.ORIGINAL = {**PictureDesktop.ORIGINAL, "color-scheme": "default"}
        self.settings = dict(self.ORIGINAL)
        self.boot, self.written_after_reboot, self.stale = 1, [], None
        self.started, self.rebooted = 100, False

    def reboot(self):
        if self.quirk == "stale":
            self.stale = self.read_ppm(None)
        # A relogin alone: a new compositor on the boot that was already up.
        if self.quirk not in ("same-compositor", "same-boot"):
            self.boot += 1
        if self.quirk != "same-compositor":
            self.started += 100
        self.rebooted = True
        self.now[0] += 41
        self.workspace = 0
        if self.quirk == "key-changed":
            self.settings["picture-options"] = "zoom"

    def run(self, action, *args, timeout=30):
        if action == "gates-appearance" and args[0] == "set" and self.rebooted:
            self.written_after_reboot.append(args[1])
        if action != "gates-background-persist":
            return super().run(action, *args, timeout=timeout)
        operation, _key = args
        if operation == "start":
            self.files = {name: f"file:///run/fixture/{name}" for name in ("day.png", "night.svg", "dark.svg")}
            self.saved = dict(self.settings)
            return {"uris": self.files, "originals": {key: self.saved[key] for key in persist.KEYS}}
        if operation == "observe":
            files = sorted(self.files)
            if self.quirk == "files-gone" and self.rebooted:
                files = []
            boot = "" if self.quirk == "no-boot-id" else f"boot-{self.boot}"
            return {"boot_id": boot, "compositors": [{"pid": 900, "start_ticks": self.started}],
                    "settings": {key: self.settings[key] for key in persist.KEYS}, "files": files}
        if operation == "restore":
            if self.files is None:
                raise RuntimeError("originals.json: FileNotFoundError")
            self.restores = getattr(self, "restores", 0) + 1
            if self.quirk != "not-restored" and not (self.quirk == "restored-second" and self.restores == 1):
                self.settings = dict(self.saved)
            return {key: self.settings[key] for key in persist.KEYS}
        if operation == "stop":
            self.files = None
            return {"removed": True}
        return super().run("gates-wallpaper", operation, _key, timeout=timeout)

    def read_ppm(self, _path):
        width, height = gates.WIDTH, gates.HEIGHT
        if self.stale is not None:
            return self.stale
        if self.quirk == "fallback" and self.rebooted:
            return width, height, bytes(gates.MAGENTA) * (width * height)
        uri = self.settings["picture-uri"]
        if self.settings["color-scheme"] == "prefer-dark" and self.quirk != "dark-ignored":
            uri = self.settings["picture-uri-dark"]
        if uri.endswith("/dark.svg"):
            data = bytearray(bytes(gates.MAGENTA) * (width * height))
            for x, y in gates.PICTURE_POINTS.values():
                spot = self.placed(self.settings["picture-options"], x, y)
                if spot is not None:
                    offset = (y * width + x) * 3
                    data[offset:offset + 3] = bytes(persist.picture_color(*spot))
            return width, height, bytes(data)
        shown = self.settings["picture-uri"]
        self.settings["picture-uri"] = uri
        try:
            return super().read_ppm(_path)
        finally:
            self.settings["picture-uri"] = shown


class BackgroundPersist(unittest.TestCase):
    def run_gate(self, quirk=None, reboot=True):
        now, records = [0.0], {}
        desktop = PersistDesktop(now, quirk)

        def sleep(seconds):
            now[0] += seconds

        def monotonic():
            now[0] += 0.2
            return now[0]
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", sleep), \
                mock.patch("time.monotonic", monotonic):
            subject = persist.BackgroundPersist(
                desktop, out, lambda gate, ok, detail: records.__setitem__(gate, (ok, detail)), desktop.read_ppm)
            subject.before(desktop)
            if reboot:
                desktop.reboot()
                subject.after(desktop)
            subject.finish()
            subject.finish()
            report = json.loads(Path(out, "background-persist.json").read_text())
        self.assertEqual(list(records), [persist.GATE])
        return desktop, report, *records[persist.GATE]

    def test_the_gate_passes_without_writing_a_background_key_after_the_reboot(self):
        desktop, report, ok, detail = self.run_gate()
        self.assertTrue(ok, detail)
        self.assertIn("boot-1 -> boot-2", detail)
        self.assertEqual(desktop.written_after_reboot, ["color-scheme"])
        self.assertEqual(desktop.settings, desktop.ORIGINAL)
        self.assertIsNone(desktop.files)
        shares = [gates.shown_share(sample["seen"]) for sample in report["samples"]]
        self.assertGreaterEqual(max(shares) - min(shares), 0.5)

    def test_each_fault_fails_and_the_originals_still_come_back(self):
        for quirk, message in (("same-compositor", "same compositor process"), ("key-changed", "keys changed"),
                               ("fallback", "not where the clock is"), ("stale", "not where the clock is"),
                               ("frozen", "not where the clock is"), ("files-gone", "files did not survive"),
                               ("dark-ignored", "dark.svg")):
            with self.subTest(quirk):
                desktop, _, ok, detail = self.run_gate(quirk)
                self.assertFalse(ok)
                self.assertIn(message, detail)
                self.assertEqual(desktop.settings, desktop.ORIGINAL)
                self.assertIsNone(desktop.files)

    def test_a_new_compositor_on_the_same_boot_fails_the_gate(self):
        for quirk in ("same-boot", "no-boot-id"):
            with self.subTest(quirk):
                desktop, _, ok, detail = self.run_gate(quirk)
                self.assertFalse(ok)
                self.assertIn("boot ID did not change", detail)
                self.assertNotIn("same compositor process", detail)
                self.assertEqual(desktop.settings, desktop.ORIGINAL)
                self.assertIsNone(desktop.files)

    def test_values_that_do_not_come_back_fail_the_gate(self):
        _, _, ok, detail = self.run_gate("not-restored")
        self.assertFalse(ok)
        self.assertIn("not restored", detail)

    def test_a_restore_that_did_not_take_keeps_the_originals_for_the_next_try(self):
        desktop, records = PersistDesktop([0.0], "restored-second"), []
        with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", lambda _seconds: None):
            subject = persist.BackgroundPersist(
                desktop, out, lambda *verdict: records.append(verdict), desktop.read_ppm)
            subject.before(desktop)
            subject.recover(desktop)
            self.assertIsNot(subject.report["restored"], True)
            self.assertIsNotNone(desktop.files)
            subject.recover(desktop)
        self.assertIs(subject.report["restored"], True, subject.report["errors"])
        self.assertEqual(desktop.settings, desktop.ORIGINAL)
        self.assertIsNone(desktop.files)

    def test_a_reboot_that_never_happened_fails_the_gate(self):
        _, _, ok, detail = self.run_gate(reboot=False)
        self.assertFalse(ok)
        self.assertIn("never observed", detail)


class GuestBackgroundPersist(unittest.TestCase):
    def setUp(self):
        self.guest = load_guest()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.guest.PERSIST_PARENT = Path(directory.name)
        self.store = {key: f"'{key}'" for key in persist.KEYS}

        def call_user(*command, timeout=15):
            verb, _schema, key = command[1:4]
            if verb == "set":
                self.store[key] = command[4]
                return ""
            return self.store[key]
        self.guest.call_user = call_user
        self.guest.owned_processes = lambda name: [os.getpid()] if name == "tuna-compositor" else []

    def test_files_and_originals_live_on_storage_a_reboot_keeps(self):
        self.assertEqual(str(load_guest().PERSIST_PARENT), "/var/tmp")
        original = dict(self.store)
        uris = self.guest.background_persist("start", KEY)["uris"]
        self.assertEqual(set(uris), {"day.png", "night.svg", "cut.xml", "dark.svg"})
        accepted = self.guest.PICTURE_URI
        show = self.guest.background_persist("slideshow", KEY)["uri"]
        for uri in (show, uris["dark.svg"]):
            self.assertTrue(uri.startswith(self.guest.PERSIST_PARENT.as_uri()))
            self.assertRegex(uri.replace(self.guest.PERSIST_PARENT.as_uri(), "file:///var/tmp"), accepted)
        for key in persist.KEYS:
            self.store[key] = "'changed'"
        seen = self.guest.background_persist("observe", KEY)
        self.assertEqual(seen["settings"], dict.fromkeys(persist.KEYS, "changed"))
        self.assertEqual(seen["compositors"][0]["pid"], os.getpid())
        self.assertGreater(seen["compositors"][0]["start_ticks"], 0)
        self.assertIn("slideshow.xml", seen["files"])
        self.guest.background_persist("restore", KEY)
        self.assertEqual(self.store, original)
        self.assertTrue(self.guest.background_persist("stop", KEY)["removed"])
        self.assertEqual(list(self.guest.PERSIST_PARENT.iterdir()), [])

    def test_the_probe_serves_the_action(self):
        source = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()
        self.assertIn('elif action == "gates-background-persist":', source)


if __name__ == "__main__":
    unittest.main()
