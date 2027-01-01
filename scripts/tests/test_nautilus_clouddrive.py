#!/usr/bin/env python3
"""Unit tests for the Nautilus cloud drive plugin on a stand-in bus.

share/nautilus-python/extensions/tuna-clouddrive.py adds Open in Browser,
Copy Link, Version History and Sharing to files below a cloud folder, Open in
Browser and Copy Link to files on a drive's GVfs location, and Send to Cloud
Drive to local files outside the folders. A fake connection stands in for
org.tuna.CloudDrive here, so this needs neither PyGObject nor Nautilus. The
real service, over a mock remote, is in crates/clouddrive/tests/contract.rs.

TUNA_NAUTILUS_CLOUDDRIVE_PLUGIN names another copy of the plugin to test
(the journey job runs this against the one in the built .deb).
"""

import contextlib
import importlib.machinery
import importlib.util
import io
import os
from pathlib import Path
import sys
import tempfile
import time
import types
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
PLUGIN = Path(os.environ.get("TUNA_NAUTILUS_CLOUDDRIVE_PLUGIN")
              or ROOT / "share/nautilus-python/extensions/tuna-clouddrive.py")
URL = "https://drive.example/file/d/s3cret/view"
FILE = "/home/ada/Drive/docs/a.txt"
LABELS = ["Open in Browser", "Copy Link"]
HISTORY = "Version History…"
SHARING = "Sharing…"
SEND = "Send to Cloud Drive…"
MENU = [*LABELS, HISTORY, SHARING]
ERROR = "org.tuna.CloudDrive.Error."
# As ListLocations gives it.
LOCATION = "davs://ada%40example.com@cloud.example/remote.php/webdav/"
REMOTE = LOCATION + "docs/s3cret%20a.txt"


def load_plugin():
    loader = importlib.machinery.SourceFileLoader("tuna_clouddrive_plugin", str(PLUGIN))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


P = load_plugin()


class RemoteError(Exception):
    """What call_finish raises for a D-Bus error reply."""

    def __init__(self, name):
        super().__init__(f"GDBus.Error:{name}: raw text {URL}")
        self.name = name


class Connection:
    """Records each call; the test answers it with a value or an error."""

    def __init__(self):
        self.calls = []
        self.subscriptions = {}

    def call(self, name, path, interface, method, params, reply, flags, timeout, cancel, done):
        self.calls.append(types.SimpleNamespace(
            name=name, path=path, interface=interface, method=method, params=params,
            flags=flags, timeout=timeout, cancel=cancel, done=done))

    def signal_subscribe(self, sender, interface, member, path, _arg0, _flags, callback):
        number = len(self.subscriptions) + 1
        self.subscriptions[number] = (sender, interface, member, path, callback)
        return number

    def signal_unsubscribe(self, number):
        del self.subscriptions[number]

    def emit(self, member, *values):
        for sender, interface, name, path, callback in list(self.subscriptions.values()):
            if name == member:
                callback(self, sender, path, interface, name,
                         types.SimpleNamespace(unpack=lambda: values))

    def call_finish(self, result):
        if isinstance(result, Exception):
            raise result
        return types.SimpleNamespace(unpack=lambda: result)

    def named(self, method):
        return [call for call in self.calls if call.method == method]

    def answer(self, method, result):
        self.named(method)[-1].done(self, result)


class Info:
    """A Nautilus.FileInfo."""

    def __init__(self, path, scheme="file", directory=False, uri=None):
        self.path, self.scheme, self.directory = path, scheme, directory
        self.uri = uri

    def get_uri(self):
        return self.uri or f"{self.scheme}://{self.path}"

    def get_uri_scheme(self):
        return self.scheme

    def is_directory(self):
        return self.directory

    def get_location(self):
        return types.SimpleNamespace(get_path=lambda: self.path)


class PluginTest(unittest.TestCase):
    def setUp(self):
        self.gio, glib = mock.Mock(), mock.Mock()
        self.gio.DBusError.get_remote_error = lambda error: error.name
        glib.Variant = lambda _signature, value: value
        self.launched, self.copied = [], []
        for name, value in (("Gio", self.gio), ("GLib", glib),
                            ("launch", lambda url, _failed: self.launched.append(url)),
                            ("copy", lambda url, _failed: self.copied.append(url))):
            patcher = mock.patch.object(P, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        self.bus = Connection()
        self.cloud = P.CloudDrive()

    def start(self, *roots):
        self.cloud.appeared(self.bus, P.NAME, ":1.7")
        self.bus.answer("ListFolders", ([("Mock Drive", root) for root in roots],))

    def labels(self, *infos):
        return [item.label for item in P.menu_for(list(infos), self.cloud)]

    def click(self, label):
        [item] = [i for i in P.items_for([FILE], self.cloud) if i.label == label]
        item.action()


class MenuTest(PluginTest):
    def test_one_file_below_a_cloud_folder_has_all_items(self):
        self.start("/home/ada/Other", "/home/ada/Drive")
        self.assertEqual(self.labels(Info(FILE)), MENU)
        self.assertEqual(self.labels(Info("/home/ada/Drive/Ünï <b>.gdoc")), MENU)

    def test_a_file_outside_the_cloud_folders_has_none(self):
        self.start("/home/ada/Drive")
        for path in ("/home/ada/Drive2/a.txt", "/home/ada/a.txt", "/home/ada/Drive",
                     "/a/home/ada/Drive/a.txt", "/home/ada/Drive/../a.txt"):
            with self.subTest(path=path):
                self.assertEqual(self.labels(Info(path)), [])

    def test_other_selections_have_none(self):
        self.start("/home/ada/Drive")
        for name, infos in {
            "nothing": [],
            "several": [Info(FILE), Info("/home/ada/Drive/b.txt")],
            "a folder": [Info("/home/ada/Drive/docs", directory=True)],
            # GVFS gives such a file a local path too, through its FUSE mount.
            "not a file URI": [Info(FILE, scheme="google-drive")],
            "no local path": [Info(None)],
            "not UTF-8": [Info("/home/ada/Drive/\udcff.txt")],
        }.items():
            with self.subTest(name):
                self.assertEqual(self.labels(*infos), [])

    def test_nothing_without_the_service_or_before_it_answers(self):
        self.assertEqual(self.labels(Info(FILE)), [])
        self.cloud.appeared(self.bus, P.NAME, ":1.7")
        self.assertEqual(self.labels(Info(FILE)), [])
        self.bus.answer("ListFolders", RemoteError("org.freedesktop.DBus.Error.NoReply"))
        self.assertEqual(self.labels(Info(FILE)), [])

    def test_the_folders_are_forgotten_when_the_service_vanishes(self):
        self.start("/home/ada/Drive")
        self.cloud.vanished(self.bus, P.NAME)
        self.assertEqual(self.labels(Info(FILE)), [])

    def test_an_answer_of_a_service_that_is_gone_is_ignored(self):
        self.cloud.appeared(self.bus, P.NAME, ":1.7")
        [old] = self.bus.named("ListFolders")
        self.cloud.vanished(self.bus, P.NAME)
        old.done(self.bus, ([("Mock Drive", "/home/ada/Drive")],))
        self.assertEqual(self.labels(Info(FILE)), [])
        self.cloud.appeared(self.bus, P.NAME, ":1.8")
        old.done(self.bus, ([("Mock Drive", "/home/ada/Drive")],))
        self.assertEqual(self.labels(Info(FILE)), [])

    def test_building_the_menu_calls_nothing(self):
        self.start("/home/ada/Drive")
        self.bus.calls.clear()
        self.gio.reset_mock()
        self.assertEqual(self.labels(Info(FILE)), MENU)
        self.assertEqual(self.labels(Info("/home/ada/a.txt")), [])
        self.assertEqual(self.bus.calls, [])
        self.assertEqual(self.gio.mock_calls, [])

    def test_the_service_is_watched_once_and_never_started(self):
        self.cloud.watch()
        self.cloud.watch()
        self.gio.bus_watch_name.assert_called_once_with(
            self.gio.BusType.SESSION, "org.tuna.CloudDrive",
            self.gio.BusNameWatcherFlags.NONE, self.cloud.appeared, self.cloud.vanished)
        self.start("/home/ada/Drive")
        self.click("Copy Link")
        for call in self.bus.calls:
            self.assertEqual(call.flags, self.gio.DBusCallFlags.NO_AUTO_START, call.method)
            self.assertGreater(call.timeout, 0, call.method)


class ActionTest(PluginTest):
    def setUp(self):
        super().setUp()
        self.start("/home/ada/Drive")

    def failure(self, label, result):
        """The notification after GetWebUrl gives result, checked to hold
        neither the address nor the raw error."""
        self.bus.calls.clear()
        log = io.StringIO()
        with contextlib.redirect_stderr(log), contextlib.redirect_stdout(log):
            self.click(label)
            self.bus.answer("GetWebUrl", result)
            [sent] = self.bus.named("Notify")
            # No notification server: the log is no place for them either.
            sent.done(self.bus, RemoteError("org.freedesktop.DBus.Error.ServiceUnknown"))
        self.assertEqual(sent.name, "org.freedesktop.Notifications")
        _app, _id, _icon, summary, body, actions, _hints, _timeout = sent.params
        self.assertEqual(actions, [])
        for text in (summary, body, log.getvalue()):
            for secret in ("s3cret", "://", "raw text", "Error", "a.txt"):
                self.assertNotIn(secret, text)
        # A server may read the body as markup.
        self.assertNotRegex(body, "[<>&]")
        return summary, body

    def test_open_and_copy_use_the_address_of_the_file(self):
        for label, used, unused in (("Open in Browser", self.launched, self.copied),
                                    ("Copy Link", self.copied, self.launched)):
            with self.subTest(label):
                self.bus.calls.clear()
                self.launched.clear()
                self.copied.clear()
                self.click(label)
                [call] = self.bus.calls
                self.assertEqual((call.name, call.path, call.interface, call.method, call.params),
                                 ("org.tuna.CloudDrive", "/org/tuna/CloudDrive",
                                  "org.tuna.CloudDrive1", "GetWebUrl", (FILE,)))
                self.assertEqual(used, [])
                self.bus.answer("GetWebUrl", (URL,))
                self.assertEqual((used, unused), ([URL], []))
                self.assertEqual(self.bus.named("Notify"), [])

    def test_an_address_that_is_not_https_is_refused(self):
        for url in ("http://drive.example/s3cret", "file:///s3cret", "javascript:s3cret", "",
                    "https:///s3cret", "https://[s3cret", "https://ada:s3cret@drive.example/",
                    "https://drive.example/s3cret\n", " https://drive.example/s3cret"):
            for label in LABELS:
                with self.subTest(url=url, label=label):
                    self.failure(label, (url,))
        self.assertEqual((self.launched, self.copied), ([], []))

    def test_each_error_has_its_own_fixed_message(self):
        def body(name):
            return self.failure("Copy Link", RemoteError(name))[1]

        known = [body(f"org.tuna.CloudDrive.Error.{name}")
                 for name in ("NoWebUrl", "NotFound", "Offline")]
        self.assertIn("no web page", known[0])
        self.assertIn("not found", known[1])
        self.assertIn("offline", known[2])
        other = {body(name) for name in (
            "org.tuna.CloudDrive.Error.Failed", "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.example.NoWebUrl")}
        self.assertEqual(len(other), 1)
        self.assertEqual(len({*known, *other}), 4)

    def test_the_notification_names_the_action(self):
        error = RemoteError("org.tuna.CloudDrive.Error.Offline")
        self.assertEqual([self.failure(label, error)[0] for label in LABELS],
                         ["Could not open in the browser", "Could not copy the link"])

    def test_a_launcher_or_clipboard_failure_is_reported(self):
        def broken(url, _failed):
            raise RuntimeError(f"cannot use {url}")

        with mock.patch.object(P, "launch", broken), mock.patch.object(P, "copy", broken):
            for label in LABELS:
                self.failure(label, (URL,))
        with mock.patch.object(P, "launch", lambda _url, failed: failed()):
            self.failure("Open in Browser", (URL,))

    def test_a_click_never_raises(self):
        log = io.StringIO()
        with contextlib.redirect_stderr(log), \
                mock.patch.object(self.bus, "call", side_effect=RuntimeError(URL)):
            for label in LABELS:
                self.click(label)
        self.assertNotIn("s3cret", log.getvalue())
        self.assertIn("Could not copy the link", log.getvalue())


PIN_LABELS = ["Always Keep on This Device", "Free Up Space"]
OWN = "fuse.tuna-clouddrive"


def mount_line(point, kind=OWN):
    return f"40 22 0:40 / {point} rw,nosuid shared:2 master:1 - {kind} source rw\n"


class MountedTest(PluginTest):
    """Real files; the mount table is a file of the test's own."""

    def setUp(self):
        super().setUp()
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.dir = Path(temporary.name).resolve()
        self.drive = self.dir / "My Drive"
        (self.drive / "docs").mkdir(parents=True)
        self.path = str(self.drive / "docs/s3cret.txt")
        Path(self.path).write_text("x")
        self.table = self.dir / "mountinfo"
        patcher = mock.patch.object(P, "MOUNTINFO", str(self.table))
        patcher.start()
        self.addCleanup(patcher.stop)
        self.escaped = str(self.drive).replace(" ", "\\040")
        self.mount(mount_line(self.escaped))
        self.start(str(self.drive))

    def mount(self, *lines):
        self.table.write_text("22 1 0:21 / / rw - ext4 /dev/sda rw\n" + "".join(lines))

    def offered(self, *infos):
        labels = self.labels(*(infos or [Info(self.path)]))
        return [label for label in labels if label in PIN_LABELS]


class PinTest(MountedTest):
    def test_both_show_for_a_file_of_a_mounted_drive(self):
        self.assertEqual(self.labels(Info(self.path)), [*MENU, *PIN_LABELS])
        # The mount on top counts.
        self.mount(mount_line(self.escaped, "tmpfs"), mount_line(self.escaped))
        self.assertEqual(self.offered(), PIN_LABELS)

    def test_neither_shows_without_the_drives_own_mount_at_the_root(self):
        for name, lines in {
            "not mounted": [],
            "another FUSE type": [mount_line(self.escaped, "fuse.sshfs")],
            "covered": [mount_line(self.escaped), mount_line(self.escaped, "tmpfs")],
            "above the root": [mount_line(str(self.dir))],
            "below the root": [mount_line(self.escaped + "/docs")],
            "a line that cannot be read": [mount_line(self.escaped), "41 22 0:41 /\n"],
            "a line without a type": [mount_line(self.escaped), "41 22 0:41 / /x rw -\n"],
        }.items():
            with self.subTest(name):
                self.mount(*lines)
                self.assertEqual(self.offered(), [])
                self.assertEqual(self.labels(Info(self.path)), MENU)
        self.table.unlink()
        self.assertEqual(self.offered(), [])

    def test_only_a_local_regular_file_below_the_root(self):
        link = str(self.drive / "link")
        os.symlink(self.path, link)
        outside = self.dir / "a.txt"
        outside.write_text("x")
        for name, infos in {
            "a symlink": [Info(link)],
            "missing": [Info(str(self.drive / "missing"))],
            "outside": [Info(str(outside))],
        }.items():
            with self.subTest(name):
                self.assertEqual(self.offered(*infos), [])

    def test_building_the_menu_calls_nothing(self):
        self.bus.calls.clear()
        self.gio.reset_mock()
        self.assertEqual(self.offered(), PIN_LABELS)
        self.assertEqual((self.bus.calls, self.gio.mock_calls), ([], []))

    def click_pin(self, label):
        self.bus.calls.clear()
        [item] = [i for i in P.items_for([self.path], self.cloud) if i.label == label]
        item.action()
        [call] = self.bus.calls
        return call

    def test_each_item_calls_its_method_without_blocking(self):
        for label, method in zip(PIN_LABELS, ("Pin", "FreeUpSpace")):
            with self.subTest(label):
                call = self.click_pin(label)
                self.assertEqual((call.method, call.params), (method, (self.path,)))
                self.assertEqual(call.flags, self.gio.DBusCallFlags.NO_AUTO_START)
                self.assertGreaterEqual(call.timeout, 10 * 60_000)
                self.bus.answer(method, ())
                self.assertEqual(self.bus.named("Notify"), [])

    def told(self, label, result):
        """The one notification after the call of label gives result."""
        call = self.click_pin(label)
        log = io.StringIO()
        with contextlib.redirect_stderr(log):
            call.done(self.bus, result)
            [sent] = self.bus.named("Notify")
            sent.done(self.bus, RemoteError("org.freedesktop.DBus.Error.ServiceUnknown"))
        summary, body = sent.params[3], sent.params[4]
        for text in (summary, body, log.getvalue()):
            self.assertNotRegex(text, "s3cret|raw text|://|Error|My Drive")
        self.assertNotRegex(body, "[<>&]")
        return summary, body

    def test_each_failure_has_a_fixed_message(self):
        for label in PIN_LABELS:
            with self.subTest(label):
                bodies = {name: self.told(label, RemoteError(ERROR + name))[1]
                          for name in ("UnsyncedChanges", "WebOnly", "Offline",
                                       "NotFound", "InvalidPath", "Failed")}
                self.assertEqual(len(set(bodies.values())), len(bodies))
                self.assertIn("not synced", bodies["UnsyncedChanges"])
                self.assertIn("web", bodies["WebOnly"])
                self.assertIn("offline", bodies["Offline"])
                # What an open or a held file gives.
                self.assertIn("open", bodies["Failed"])
                self.assertIn("holding", bodies["Failed"])

    def test_no_answer_is_not_told_as_a_failure(self):
        for label in PIN_LABELS:
            for name in ("", "org.freedesktop.DBus.Error.NoReply"):
                with self.subTest(label=label, name=name):
                    summary, body = self.told(label, RemoteError(name))
                    self.assertNotRegex((summary + body).lower(), "could not|fail|went wrong")
                    self.assertIn("may still be working", body)

    def test_a_click_never_raises(self):
        log = io.StringIO()
        items = P.items_for([self.path], self.cloud)
        with contextlib.redirect_stderr(log), \
                mock.patch.object(self.bus, "call", side_effect=RuntimeError(self.path)):
            for item in items:
                if item.label in PIN_LABELS:
                    item.action()
        self.assertNotIn("s3cret", log.getvalue())


class SeveralPinTest(MountedTest):
    """The same two items for a selection of several files."""

    def setUp(self):
        super().setUp()
        self.paths = [self.path]
        for name in ("docs/b-s3cret.txt", "c-s3cret.txt"):
            Path(self.drive / name).write_text("x")
            self.paths.append(str(self.drive / name))

    def infos(self, *more):
        return [Info(path) for path in (*self.paths, *more)]

    def click_all(self, label):
        self.bus.calls.clear()
        [item] = [i for i in P.menu_for(self.infos(), self.cloud) if i.label == label]
        item.action()

    def test_several_files_of_mounted_drives_have_only_the_two_items(self):
        self.assertEqual(self.labels(*self.infos()), PIN_LABELS)
        other = self.dir / "Other"
        other.mkdir()
        (other / "a.txt").write_text("x")
        self.mount(mount_line(self.escaped), mount_line(str(other)))
        self.start(str(self.drive), str(other))
        self.assertEqual(self.offered(*self.infos(str(other / "a.txt"))), PIN_LABELS)

    def test_a_mixed_selection_has_neither(self):
        outside = self.dir / "a.txt"
        outside.write_text("x")
        link = str(self.drive / "link")
        os.symlink(self.path, link)
        unmounted = self.dir / "Other"
        unmounted.mkdir()
        (unmounted / "a.txt").write_text("x")
        self.start(str(self.drive), str(unmounted))
        for name, info in {
            "outside": Info(str(outside)),
            "a symlink": Info(link),
            "missing": Info(str(self.drive / "missing")),
            "the drive root": Info(str(self.drive), directory=True),
            "a drive that is not mounted": Info(str(unmounted / "a.txt")),
            "not local": Info(self.path, scheme="dav"),
        }.items():
            with self.subTest(name):
                self.assertEqual(self.labels(*self.infos(), info), [])
                self.assertEqual(self.labels(info, *self.infos()), [])

    def test_building_the_menu_for_several_calls_nothing(self):
        self.bus.calls.clear()
        self.gio.reset_mock()
        self.assertEqual(self.offered(*self.infos()), PIN_LABELS)
        self.assertEqual((self.bus.calls, self.gio.mock_calls), ([], []))

    def test_each_file_has_its_own_call_one_after_another(self):
        for label, method in zip(PIN_LABELS, ("Pin", "FreeUpSpace")):
            with self.subTest(label):
                self.click_all(label)
                for number, path in enumerate(self.paths, 1):
                    self.assertEqual(len(self.bus.calls), number)
                    call = self.bus.calls[-1]
                    self.assertEqual((call.method, call.params), (method, (path,)))
                    self.assertEqual(call.flags, self.gio.DBusCallFlags.NO_AUTO_START)
                    self.assertGreaterEqual(call.timeout, 10 * 60_000)
                    call.done(self.bus, ())
                self.assertEqual(len(self.bus.calls), len(self.paths))

    def test_failures_of_some_files_are_one_fixed_notification_at_the_end(self):
        for label in PIN_LABELS:
            for name in (ERROR + "UnsyncedChanges", "org.freedesktop.DBus.Error.NoReply"):
                with self.subTest(label=label, name=name):
                    self.click_all(label)
                    for result in (RemoteError(name), RemoteError(ERROR + "Offline"), ()):
                        self.assertEqual(self.bus.named("Notify"), [])
                        self.bus.calls[-1].done(self.bus, result)
                    [sent] = self.bus.named("Notify")
                    summary, body = sent.params[3], sent.params[4]
                    self.assertIn("some of the selected items", body.lower())
                    self.assertIn("may not have been", body)
                    self.assertNotRegex(summary + body, "s3cret|raw text|://|Error|My Drive")
                    self.assertNotRegex(body, "[<>&]")

    def test_a_call_that_cannot_be_made_does_not_stop_the_others(self):
        for label in PIN_LABELS:
            with self.subTest(label):
                called, told = [], []

                def call(_method, params, *_args):
                    called.append(params[0])
                    raise RuntimeError(params[0])

                with mock.patch.object(self.cloud, "call", call), \
                        mock.patch.object(P, "notify", lambda *args: told.append(args)):
                    self.click_all(label)
                self.assertEqual((called, len(told)), (self.paths, 1))


class FolderPinTest(MountedTest):
    """The same two items for folders."""

    def setUp(self):
        super().setUp()
        self.folder = str(self.drive / "docs")
        self.second = str(self.drive / "s3cret-more")
        os.mkdir(self.second)

    def info(self, path=None):
        return Info(path or self.folder, directory=True)

    def item(self, label, *infos):
        [item] = [i for i in P.menu_for(list(infos), self.cloud) if i.label == label]
        return item

    def test_a_folder_below_the_root_of_a_mounted_drive_has_only_the_two_items(self):
        self.assertEqual(self.labels(self.info()), PIN_LABELS)
        self.assertEqual(self.labels(self.info(), self.info(self.second)), PIN_LABELS)
        for infos in ((self.info(), Info(self.path)), (Info(self.path), self.info())):
            self.assertEqual(self.labels(*infos), PIN_LABELS)

    def test_folders_that_do_not_qualify_have_none(self):
        link = str(self.drive / "link")
        os.symlink(self.folder, link)
        outside = self.dir / "outside"
        outside.mkdir()
        unmounted = self.dir / "Other"
        (unmounted / "docs").mkdir(parents=True)
        odd = str(self.drive / "\udcff")
        os.mkdir(odd)
        self.start(str(self.drive), str(unmounted))
        for name, info in {
            "the drive root": self.info(str(self.drive)),
            "a symlink": self.info(link),
            "missing": self.info(str(self.drive / "missing")),
            "outside": self.info(str(outside)),
            "a drive that is not mounted": self.info(str(unmounted / "docs")),
            "on a GVfs location": Info(self.folder, scheme="davs", directory=True),
            "no local path": Info(None, directory=True),
            "not UTF-8": self.info(odd),
        }.items():
            with self.subTest(name):
                self.assertEqual(self.labels(info), [])
                self.assertEqual(self.labels(info, self.info()), [])
                self.assertEqual(self.labels(Info(self.path), info), [])

    def test_keep_is_shown_for_a_folder_that_is_pinned(self):
        self.bus.answer("ListPinned", ([self.folder, self.path],))
        self.assertEqual(self.labels(self.info()), PIN_LABELS)
        self.assertEqual(self.labels(self.info(), Info(self.path)), PIN_LABELS)
        self.assertEqual(self.labels(Info(self.path))[-1:], ["Free Up Space"])
        self.assertNotIn("Always Keep on This Device", self.labels(Info(self.path)))

    def test_building_the_menu_calls_nothing(self):
        self.bus.calls.clear()
        self.gio.reset_mock()
        self.assertEqual(self.labels(self.info()), PIN_LABELS)
        self.assertEqual((self.bus.calls, self.gio.mock_calls), ([], []))

    def test_a_folder_has_one_call_and_one_fixed_text_for_any_failure(self):
        texts = []
        for label, method in zip(PIN_LABELS, ("Pin", "FreeUpSpace")):
            seen = set()
            for result in ((), RemoteError(ERROR + "UnsyncedChanges"),
                           RemoteError(ERROR + "Offline"), RemoteError(ERROR + "Failed"),
                           RemoteError("org.freedesktop.DBus.Error.NoReply")):
                with self.subTest(label=label, result=result):
                    self.bus.calls.clear()
                    self.item(label, self.info()).action()
                    [call] = self.bus.calls
                    self.assertEqual((call.method, call.params), (method, (self.folder,)))
                    self.assertGreaterEqual(call.timeout, 10 * 60_000)
                    call.done(self.bus, result)
                    sent = self.bus.named("Notify")
                    if result == ():
                        self.assertEqual(sent, [])
                        continue
                    seen.add((sent[0].params[3], sent[0].params[4]))
            [(summary, body)] = seen
            self.assertIn("folder", body)
            self.assertIn("may not have been", body)
            self.assertNotRegex(summary + body, "s3cret|docs|raw text|://|Error|My Drive")
            self.assertNotRegex(body, "[<>&]")
            texts.append(body)
        self.assertEqual(len(set(texts)), 2)

    def test_several_folders_and_files_have_a_call_each(self):
        paths = [self.folder, self.path, self.second]
        infos = [self.info(), Info(self.path), self.info(self.second)]
        for label, method in zip(PIN_LABELS, ("Pin", "FreeUpSpace")):
            with self.subTest(label):
                self.bus.calls.clear()
                self.item(label, *infos).action()
                for path in paths:
                    call = self.bus.calls[-1]
                    self.assertEqual((call.method, call.params), (method, (path,)))
                    call.done(self.bus, ())
                self.assertEqual(len(self.bus.calls), len(paths))


def remote(uri=REMOTE, directory=False):
    """A file on a GVfs mount, which has a local path through FUSE too."""
    return Info("/run/user/1000/gvfs/dav/a.txt", scheme=uri.split(":", 1)[0],
                directory=directory, uri=uri)


class PinnedTest(MountedTest):
    """What the service says is kept on this device."""

    def setUp(self):
        super().setUp()
        self.other = str(self.drive / "docs/b.txt")
        Path(self.other).write_text("x")

    def known(self, *paths):
        self.bus.answer("ListPinned", (list(paths),))

    def both(self):
        return self.offered(Info(self.path), Info(self.other))

    def test_a_pinned_file_is_not_offered_to_be_kept(self):
        self.known(self.path)
        self.assertEqual(self.offered(), ["Free Up Space"])
        self.assertEqual(self.offered(Info(self.other)), PIN_LABELS)

    def test_keep_is_hidden_only_when_every_selected_file_is_pinned(self):
        self.known(self.path)
        self.assertEqual(self.both(), PIN_LABELS)
        self.bus.emit("PinnedChanged", self.other, True)
        self.assertEqual(self.both(), ["Free Up Space"])
        self.bus.emit("PinnedChanged", self.path, False)
        self.assertEqual(self.both(), PIN_LABELS)

    def test_both_show_while_the_set_is_unknown(self):
        self.assertEqual(self.offered(), PIN_LABELS)
        self.bus.emit("PinnedChanged", self.path, True)
        self.assertEqual(self.offered(), PIN_LABELS)
        # An older service has no ListPinned.
        log = io.StringIO()
        with contextlib.redirect_stderr(log):
            self.known_error()
        self.assertEqual((self.offered(), log.getvalue()), (PIN_LABELS, ""))

    def known_error(self):
        self.bus.answer("ListPinned",
                        RemoteError("org.freedesktop.DBus.Error.UnknownMethod"))

    def test_a_failed_read_forgets_the_set(self):
        self.known(self.path)
        self.bus.emit("StatusChanged", "syncing", 1)
        self.known_error()
        self.assertEqual(self.offered(), PIN_LABELS)

    def test_each_status_change_reads_the_set_again(self):
        self.known()
        self.bus.emit("StatusChanged", "up-to-date", 0)
        self.known(self.path)
        self.assertEqual(self.offered(), ["Free Up Space"])

    def test_a_late_reply_does_not_overwrite_a_newer_signal(self):
        self.bus.emit("PinnedChanged", self.path, True)
        self.known()
        self.assertEqual(self.offered(), ["Free Up Space"])
        self.bus.emit("StatusChanged", "syncing", 1)
        self.bus.emit("PinnedChanged", self.path, False)
        self.known(self.path)
        self.assertEqual(self.offered(), PIN_LABELS)

    def test_only_the_newest_read_counts(self):
        [old] = self.bus.named("ListPinned")
        self.bus.emit("StatusChanged", "syncing", 1)
        self.known()
        old.done(self.bus, ([self.path],))
        self.assertEqual(self.offered(), PIN_LABELS)

    def test_the_set_of_a_service_that_is_gone_is_forgotten_and_ignored(self):
        [old] = self.bus.named("ListPinned")
        self.known(self.path)
        self.cloud.vanished(self.bus, P.NAME)
        self.assertIsNone(self.cloud.pinned)
        old.done(self.bus, ([self.path],))
        self.assertIsNone(self.cloud.pinned)
        self.start(str(self.drive))
        self.assertEqual(self.offered(), PIN_LABELS)

    def test_the_set_is_read_without_starting_the_service_or_at_the_menu(self):
        [call] = self.bus.named("ListPinned")
        self.assertEqual(call.flags, self.gio.DBusCallFlags.NO_AUTO_START)
        self.known(self.path)
        self.bus.calls.clear()
        self.offered()
        self.assertEqual(self.bus.calls, [])


class LocationTest(PluginTest):
    def setUp(self):
        super().setUp()
        self.start("/home/ada/Drive")
        self.bus.answer("ListLocations", ([LOCATION],))

    def test_the_locations_are_asked_for_without_blocking_or_starting_the_service(self):
        [call] = self.bus.named("ListLocations")
        self.assertEqual((call.params, call.flags),
                         (None, self.gio.DBusCallFlags.NO_AUTO_START))
        self.assertGreater(call.timeout, 0)

    def test_one_file_on_a_location_has_the_two_read_only_items(self):
        for uri in (REMOTE, LOCATION + "a.txt",
                    # The same location, as GVfs may write it.
                    "davs://ada@example.com@CLOUD.Example:443/remote%2Ephp/webdav/a.txt"):
            with self.subTest(uri=uri):
                self.assertEqual(self.labels(remote(uri)), LABELS)

    def test_other_locations_and_selections_have_none(self):
        user = "ada%40example.com"
        file = "cloud.example/remote.php/webdav/a.txt"
        for name, infos in {
            "another user": [remote(f"davs://bob@{file}")],
            "no user": [remote(f"davs://{file}")],
            "another server": [remote(f"davs://{user}@other.example/remote.php/webdav/a.txt")],
            "another port": [remote(f"davs://{user}@cloud.example:8443/remote.php/webdav/a.txt")],
            "a bad port": [remote(f"davs://{user}@cloud.example:x/remote.php/webdav/a.txt")],
            "another scheme": [remote(f"dav://{user}@{file}")],
            "not WebDAV": [remote(f"sftp://{user}@{file}")],
            "above the location": [remote(f"davs://{user}@cloud.example/remote.php/a.txt")],
            "beside it": [remote(LOCATION[:-1] + "2/a.txt")],
            "the location itself": [remote(LOCATION)],
            "dot parts": [remote(LOCATION + "%2E%2E/a.txt")],
            "a folder": [remote(LOCATION + "docs", directory=True)],
            "several": [remote(), remote(LOCATION + "b.txt")],
            "with a cloud file": [remote(), Info(FILE)],
            "with a local file": [Info("/home/ada/a.txt"), remote()],
        }.items():
            with self.subTest(name):
                self.assertEqual(self.labels(*infos), [])

    def test_both_actions_ask_for_the_address_of_the_uri(self):
        for label, used in (("Open in Browser", self.launched), ("Copy Link", self.copied)):
            with self.subTest(label):
                self.bus.calls.clear()
                [item] = [i for i in P.menu_for([remote()], self.cloud) if i.label == label]
                item.action()
                [call] = self.bus.calls
                self.assertEqual((call.method, call.params), ("GetLocationWebUrl", (REMOTE,)))
                self.assertEqual(call.flags, self.gio.DBusCallFlags.NO_AUTO_START)
                self.assertEqual(call.timeout, P.WEB_URL_TIMEOUT)
                self.bus.answer("GetLocationWebUrl", (URL,))
                self.assertEqual(used, [URL])

    def test_a_failure_is_one_notification_without_the_uri(self):
        for result in (("http://drive.example/s3cret",), RemoteError(ERROR + "InvalidPath")):
            with self.subTest(result=result):
                self.bus.calls.clear()
                log = io.StringIO()
                with contextlib.redirect_stderr(log):
                    P.menu_for([remote()], self.cloud)[0].action()
                    self.bus.answer("GetLocationWebUrl", result)
                    [sent] = self.bus.named("Notify")
                    sent.done(self.bus, RemoteError("org.freedesktop.DBus.Error.ServiceUnknown"))
                self.assertNotRegex(sent.params[3] + sent.params[4] + log.getvalue(),
                                    "s3cret|raw text|://")
        self.assertEqual(self.launched, [])

    def test_a_failed_list_of_locations_leaves_the_folder_items(self):
        self.start("/home/ada/Drive")
        log = io.StringIO()
        with contextlib.redirect_stderr(log):
            self.bus.answer("ListLocations", RemoteError("org.freedesktop.DBus.Error.NoReply"))
        self.assertNotIn("s3cret", log.getvalue())
        self.assertEqual(self.labels(remote()), [])
        self.assertEqual(self.labels(Info(FILE)), MENU)

    def test_the_locations_of_a_service_that_is_gone_are_forgotten_and_ignored(self):
        [old] = self.bus.named("ListLocations")
        self.cloud.vanished(self.bus, P.NAME)
        self.assertEqual(self.labels(remote()), [])
        old.done(self.bus, ([LOCATION],))
        self.assertEqual(self.labels(remote()), [])
        self.cloud.appeared(self.bus, P.NAME, ":1.8")
        old.done(self.bus, ([LOCATION],))
        self.assertEqual(self.labels(remote()), [])

    def test_building_the_menu_calls_nothing(self):
        self.bus.calls.clear()
        self.gio.reset_mock()
        self.assertEqual(self.labels(remote()), LABELS)
        self.assertEqual((self.bus.calls, self.gio.mock_calls), ([], []))


class View:
    """The dialog, without widgets."""

    def __init__(self):
        self.asked, self.busy, self.said, self.open = [], [], [], True

    def confirm(self, question, answer):
        self.asked.append(question)
        self.answer = answer

    def set_busy(self, busy):
        self.busy.append(busy)

    def say(self, text):
        self.said.append(text)

    def is_open(self):
        return self.open


class HistoryTest(PluginTest):
    VERSIONS = [("s3cret-new", 1_800_000_000, 5_000_000_000), ("s3cret-old", 1_700_000_000, 1)]

    def setUp(self):
        super().setUp()
        self.start("/home/ada/Drive")
        self.shown = []
        patcher = mock.patch.object(P, "show_history", self.shown.append)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.log = io.StringIO()
        for redirect in (contextlib.redirect_stderr, contextlib.redirect_stdout):
            context = redirect(self.log)
            context.__enter__()
            self.addCleanup(context.__exit__, None, None, None)
        self.view = View()

    def tearDown(self):
        self.assertNotIn("s3cret", self.log.getvalue())
        self.assertNotIn("raw text", self.log.getvalue())

    def history(self, versions=VERSIONS):
        self.click(HISTORY)
        self.bus.answer("ListVersions", (versions,))
        return self.shown[-1]

    def restore(self, result):
        """What the dialog says when RestoreVersion gives result."""
        history = self.history()
        history.restore(0, self.view)
        self.view.answer(True)
        self.bus.answer("RestoreVersion", result)
        return self.view.said[-1]

    def test_the_versions_are_asked_for_without_blocking_or_starting_the_service(self):
        self.bus.calls.clear()
        self.click(HISTORY)
        [call] = self.bus.calls
        self.assertEqual((call.method, call.params), ("ListVersions", (FILE,)))
        self.assertEqual(call.flags, self.gio.DBusCallFlags.NO_AUTO_START)
        self.assertGreater(call.timeout, 0)
        self.assertEqual(self.shown, [])

    def test_the_versions_are_listed_in_order_with_local_time_and_size(self):
        self.addCleanup(time.tzset)  # after the environment is restored
        with mock.patch.dict(os.environ, {"TZ": "UTC-2"}):
            time.tzset()
            history = self.history()
        texts = [entry.text for entry in history.entries]
        self.assertEqual(len(texts), 2)
        self.assertIn(time.strftime("%x", (2027, 1, 15, 10, 0, 0, 4, 15, 0)), texts[0])
        self.assertIn("10:00", texts[0])
        self.assertIn("5.0 GB", texts[0])
        self.assertIn("00:13", texts[1])
        self.assertTrue(texts[1].endswith("1 byte"), texts[1])
        for text in texts:
            self.assertNotIn("s3cret", text)

    def test_sizes_and_impossible_times_have_a_text(self):
        for size, text in ((0, "0 bytes"), (999, "999 bytes"), (1000, "1.0 kB"),
                           (999_999, "1.0 MB"), (2**64 - 1, "18.4 EB")):
            self.assertEqual(P.size_text(size), text)
        for modified in (2**63 - 1, -(2**63)):
            self.assertIn("Unknown date", P.version_text(modified, 3))

    def test_an_empty_list_says_there_are_no_earlier_versions(self):
        history = self.history([])
        self.assertEqual(history.entries, [])
        self.assertIn("no earlier versions", history.summary)
        self.assertNotIn("no earlier versions", self.history().summary)

    def test_a_listing_failure_is_one_notification(self):
        def body(result):
            self.bus.calls.clear()
            self.click(HISTORY)
            self.bus.answer("ListVersions", result)
            [sent] = self.bus.named("Notify")
            self.assertEqual(sent.params[3], "Could not show the version history")
            return sent.params[4]

        known = [body(RemoteError(ERROR + name)) for name in
                 ("UnsyncedChanges", "NoVersions", "WebOnly", "Offline", "NotFound")]
        other = body(RemoteError(ERROR + "Failed"))
        self.assertEqual(len({*known, other}), 6)
        self.assertEqual(body(RemoteError("org.freedesktop.DBus.Error.NoReply")), other)
        for text in (*known, other):
            self.assertNotRegex(text, "s3cret|raw text|[<>&]")
        self.assertEqual(self.shown, [])

    def test_a_dialog_that_cannot_be_shown_does_not_break_files(self):
        with mock.patch.object(P, "show_history", side_effect=RuntimeError("s3cret")):
            self.click(HISTORY)
            self.bus.answer("ListVersions", (self.VERSIONS,))
        self.assertEqual(len(self.bus.named("Notify")), 1)
        with mock.patch.object(self.bus, "call", side_effect=RuntimeError("s3cret")):
            self.click(HISTORY)

    def test_cancel_restores_nothing(self):
        history = self.history()
        history.restore(0, self.view)
        [question] = self.view.asked
        self.assertIn(history.entries[0].text, question)
        self.assertEqual(self.bus.named("RestoreVersion"), [])
        self.view.answer(False)
        self.assertEqual(self.bus.named("RestoreVersion"), [])
        self.assertEqual((self.view.busy, self.view.said), ([], []))

    def test_confirm_restores_the_chosen_version_once(self):
        history = self.history()
        history.restore(1, self.view)
        self.view.answer(True)
        [call] = self.bus.named("RestoreVersion")
        self.assertEqual(call.params, (FILE, "s3cret-old"))
        self.assertEqual(call.flags, self.gio.DBusCallFlags.NO_AUTO_START)
        # G_MAXINT: no timeout, as the service may download the file.
        self.assertEqual(call.timeout, 2**31 - 1)
        self.bus.answer("RestoreVersion", ())
        self.assertIn("was restored", self.view.said[-1])
        self.assertEqual(self.bus.named("Notify"), [])

    def test_restore_is_disabled_while_one_is_running(self):
        history = self.history()
        history.restore(0, self.view)
        first = self.view.answer
        history.restore(1, self.view)
        second = self.view.answer
        first(True)
        self.assertEqual(self.view.busy, [True])
        second(True)
        history.restore(1, self.view)
        self.assertEqual(len(self.view.asked), 2)
        self.assertEqual(len(self.bus.named("RestoreVersion")), 1)
        self.bus.answer("RestoreVersion", ())
        self.assertEqual(self.view.busy, [True, False])
        history.restore(1, self.view)
        self.view.answer(True)
        self.assertEqual(len(self.bus.named("RestoreVersion")), 2)

    def test_each_restore_error_has_its_own_fixed_text(self):
        names = ("UnsyncedChanges", "NoVersions", "WebOnly", "Offline", "NotFound", "Failed")
        texts = [self.restore(RemoteError(ERROR + name)) for name in names]
        self.assertEqual(len(set(texts)), len(names))
        for text in texts:
            self.assertNotRegex(text, "s3cret|raw text|[<>&]")
        self.assertEqual(self.restore(RemoteError("org.freedesktop.DBus.Error.NoReply")), texts[-1])
        self.assertEqual(self.view.busy[-2:], [True, False])
        # The restore may have happened before the download or the reply was lost.
        for name in ("Offline", "NotFound", "Failed"):
            self.assertIn("may have been restored", texts[names.index(name)], name)

    def test_the_outcome_after_the_dialog_is_closed_is_a_notification(self):
        history = self.history()
        history.restore(0, self.view)
        self.view.answer(True)
        self.view.open = False
        self.bus.answer("RestoreVersion", RemoteError(ERROR + "Offline"))
        [sent] = self.bus.named("Notify")
        self.assertIn("offline", sent.params[4])
        self.assertEqual(self.view.said.count(sent.params[4]), 0)

    def test_a_restore_that_cannot_be_sent_never_raises(self):
        history = self.history()
        history.restore(0, self.view)
        with mock.patch.object(self.bus, "call", side_effect=RuntimeError("s3cret")):
            self.view.answer(True)
        self.assertEqual(self.view.busy, [True, False])
        self.assertIn("may have been restored", self.view.said[-1])


class SharingTest(PluginTest):
    SHARES = [("person", "edit", "Bob <b>&"), ("group", "view", "Staff"),
              ("public-link", "view", ""), ("other", "view", ""), ("person", "view", "")]

    def setUp(self):
        super().setUp()
        self.start("/home/ada/Drive")
        self.shown = []
        patcher = mock.patch.object(P, "show_sharing", self.shown.append)
        patcher.start()
        self.addCleanup(patcher.stop)

    def sharing(self, shares=SHARES):
        self.click(SHARING)
        self.bus.answer("ListShares", (shares,))
        return self.shown[-1]

    def test_the_shares_are_asked_for_without_blocking_or_starting_the_service(self):
        self.bus.calls.clear()
        self.click(SHARING)
        [call] = self.bus.calls
        self.assertEqual((call.method, call.params), ("ListShares", (FILE,)))
        self.assertEqual(call.flags, self.gio.DBusCallFlags.NO_AUTO_START)
        self.assertGreater(call.timeout, 0)
        self.assertEqual(self.shown, [])

    def test_each_row_gives_the_kind_the_access_and_the_name(self):
        sharing = self.sharing()
        self.assertEqual(sharing.path, FILE)
        self.assertEqual(sharing.rows, [
            ("Person \u2014 can edit", "Bob <b>&"), ("Group \u2014 can view", "Staff"),
            ("Anyone with the link \u2014 can view", ""), ("Other share \u2014 can view", ""),
            ("Person \u2014 can view", "")])

    def test_an_unknown_kind_or_access_is_not_presented_as_a_known_one(self):
        self.assertEqual(self.sharing([("s3cret", "s3cret", "")]).rows,
                         [("Other share \u2014 access unknown", "")])
        # Whatever the service says, a link has no name to show.
        self.assertEqual(self.sharing([("public-link", "edit", "s3cret")]).rows,
                         [("Anyone with the link \u2014 can edit", "")])

    def test_the_summary_always_says_that_others_may_have_access(self):
        for shares in ([], self.SHARES):
            summary = self.sharing(shares).summary
            self.assertIn("Only shares of this file itself are listed", summary)
            self.assertIn("Others may still have access", summary)
            self.assertIn("shared folder", summary)
        empty = self.sharing([])
        self.assertEqual(empty.rows, [])
        self.assertIn("No shares of this file itself were found.", empty.summary)
        self.assertNotRegex(empty.summary.lower(), "private|not shared|only you|nobody|no one")
        self.assertNotIn("No shares", self.sharing().summary)

    def test_a_listing_failure_is_one_fixed_notification(self):
        def body(result):
            self.bus.calls.clear()
            log = io.StringIO()
            with contextlib.redirect_stderr(log), contextlib.redirect_stdout(log):
                self.click(SHARING)
                self.bus.answer("ListShares", result)
                [sent] = self.bus.named("Notify")
            self.assertEqual(log.getvalue(), "")
            self.assertEqual(sent.params[3], "Could not show the sharing")
            self.assertNotRegex(sent.params[4], "s3cret|raw text|[<>&]")
            return sent.params[4]

        no_sharing, not_found, offline, other = (
            body(RemoteError(ERROR + name))
            for name in ("NoSharing", "NotFound", "Offline", "Failed"))
        self.assertIn("not available", no_sharing)
        self.assertIn("not found", not_found)
        self.assertIn("offline", offline)
        self.assertEqual(len({no_sharing, not_found, offline, other}), 4)
        self.assertEqual(body(RemoteError("org.freedesktop.DBus.Error.NoReply")), other)
        self.assertEqual(self.shown, [])

    def test_a_dialog_that_cannot_be_shown_does_not_break_files_or_log_names(self):
        log = io.StringIO()
        with contextlib.redirect_stderr(log), contextlib.redirect_stdout(log):
            with mock.patch.object(P, "show_sharing", side_effect=RuntimeError("s3cret")):
                self.click(SHARING)
                self.bus.answer("ListShares", ([("person", "view", "s3cret")],))
            [sent] = self.bus.named("Notify")
            sent.done(self.bus, RemoteError("org.freedesktop.DBus.Error.ServiceUnknown"))
            with mock.patch.object(self.bus, "call", side_effect=RuntimeError("s3cret")):
                self.click(SHARING)
        self.assertNotIn("s3cret", log.getvalue())


class SendTest(PluginTest):
    """Real files; the folder chooser is a stand-in and the copy runs at once."""

    def setUp(self):
        super().setUp()
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.dir = Path(temporary.name).resolve()
        self.drive, self.home = self.dir / "Drive", self.dir / "home"
        for folder in (self.drive / "docs", self.home / "folder"):
            folder.mkdir(parents=True)
        self.source = self.file("home/s3cret.txt", "mine")
        self.chosen, self.asked = None, []

        def choose(start, chosen):
            self.asked.append(start)
            chosen(str(self.chosen))

        for name, value in (("choose_folder", choose),
                            ("in_background", lambda fn, *args: fn(*args))):
            patcher = mock.patch.object(P, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        # GetState: the drive knows no item unless a test says so.
        self.known, self.asked_state = {}, []

        def call_sync(_name, _path, _interface, method, params, _reply, flags, timeout, _cancel):
            self.assertEqual((method, flags), ("GetState", self.gio.DBusCallFlags.NO_AUTO_START))
            self.assertGreater(timeout, 0)
            [path] = params
            self.asked_state.append(path)
            # As the service: what is there and is no file is an error.
            if os.path.lexists(path) and (os.path.islink(path) or not os.path.isfile(path)):
                raise RemoteError(ERROR + "Failed")
            answer = self.known.get(path, RemoteError(ERROR + "NotFound"))
            if isinstance(answer, Exception):
                raise answer
            return types.SimpleNamespace(unpack=lambda: (answer,))

        self.bus.call_sync = call_sync
        self.log = io.StringIO()
        for redirect in (contextlib.redirect_stderr, contextlib.redirect_stdout):
            context = redirect(self.log)
            context.__enter__()
            self.addCleanup(context.__exit__, None, None, None)
        self.start(str(self.drive))

    def tearDown(self):
        self.assertNotIn("s3cret", self.log.getvalue())

    def file(self, name, content):
        path = self.dir / name
        path.write_text(content)
        return path

    def items(self, *paths):
        infos = [p if isinstance(p, Info) else Info(str(p)) for p in paths]
        return P.items_for([P.cloud_path(i) for i in infos], self.cloud)

    def send(self, *sources, to=None):
        """Click Send, choose a folder and return the notification."""
        self.chosen = to or self.drive / "docs"
        self.bus.calls.clear()
        [item] = self.items(*(sources or [self.source]))
        item.action()
        [sent] = self.bus.named("Notify")
        _app, _id, _icon, summary, body, _actions, _hints, _timeout = sent.params
        for text in (summary, body):
            self.assertNotIn("s3cret", text)
            self.assertNotRegex(text.lower(), "uploaded|shared|[<>&]")
        return body

    def left_in(self, folder):
        return sorted(p.name for p in folder.iterdir())

    def test_local_regular_files_outside_the_drives_have_the_item(self):
        other = self.file("home/b.txt", "b")
        for paths in ([self.source], [self.source, other]):
            self.assertEqual([item.label for item in self.items(*paths)], [SEND])

    def test_other_selections_do_not_have_it(self):
        link = self.home / "link"
        link.symlink_to(self.source)
        fifo = self.home / "fifo"
        os.mkfifo(fifo)
        inside = self.file("Drive/in.txt", "x")
        for name, paths in {
            "a symlink": [link],
            "a pipe": [fifo],
            "a folder": [Info(str(self.home / "folder"), directory=True)],
            "a folder not said to be one": [self.home / "folder"],
            "a missing file": [self.home / "missing"],
            "not a file URI": [Info(str(self.source), scheme="sftp")],
            "one of several is a link": [self.source, link],
        }.items():
            with self.subTest(name):
                self.assertEqual([i.label for i in self.items(*paths)], [])
        self.assertNotIn(SEND, [i.label for i in self.items(inside)])
        self.assertNotIn(SEND, [i.label for i in self.items(self.source, inside)])
        self.cloud.vanished(self.bus, P.NAME)
        self.assertEqual(self.items(self.source), [])

    def test_building_the_menu_calls_nothing(self):
        self.bus.calls.clear()
        self.gio.reset_mock()
        self.items(self.source)
        self.assertEqual((self.bus.calls, self.asked_state, self.asked), ([], [], []))
        self.assertEqual(self.gio.mock_calls, [])

    def test_with_several_drives_the_person_picks_one(self):
        second = self.dir / "Second"
        second.mkdir()
        self.cloud.appeared(self.bus, P.NAME, ":1.8")
        self.bus.answer("ListFolders", ([("Work", str(self.drive)), ("Home", str(second))],))
        [item] = self.items(self.source)
        self.assertEqual((item.label, item.action), (SEND, None))
        self.assertEqual([child.label for child in item.children], ["Work", "Home"])
        self.assertEqual(len({child.name for child in item.children}), 2)
        self.chosen = second
        item.children[1].action()
        self.assertEqual(self.asked, [str(second)])
        self.assertEqual(self.left_in(second), ["s3cret.txt"])

    def test_the_files_are_copied_and_the_sources_stay(self):
        other = self.file("home/b.txt", "b")
        body = self.send(self.source, other, to=self.drive)
        self.assertEqual(self.asked, [str(self.drive)])
        self.assertEqual(self.left_in(self.drive), ["b.txt", "docs", "s3cret.txt"])
        self.assertEqual((self.drive / "s3cret.txt").read_text(), "mine")
        self.assertEqual((self.source.read_text(), other.read_text()), ("mine", "b"))
        self.assertIn("2 files were copied to the drive folder", body)
        self.assertIn("They upload at a later sync unless the drive is holding "
                      "local files", body)

    def test_one_copy_is_promised_no_upload_while_files_are_held(self):
        self.assertIn("It uploads at a later sync unless the drive is holding local files",
                      self.send())

    def test_what_a_drive_never_uploads_is_not_copied(self):
        stand_in = "Tuna Cloud Drives: this item opens in a web browser.\n"
        for name, content in (("a.gdoc.tuna-web", stand_in),
                              (".goutputstream-ABC123", "half"),
                              (".tuna-clouddrive-1-2.tmp", "half"),
                              (".xdp-a.txt-Ab12Cd", "half")):
            with self.subTest(name):
                body = self.send(self.file(f"home/{name}", content))
                self.assertIn("1 file could not be copied", body)
                self.assertNotIn("upload", body)
                self.assertEqual(self.left_in(self.drive / "docs"), [])
                self.assertEqual(self.asked_state, [])

    def test_other_files_with_those_endings_are_copied(self):
        others = [self.file("home/notes.tuna-web", "mine"),
                  self.file("home/.tuna-clouddrive-notes", "mine"),
                  self.file("home/x.tmp", "mine"),
                  self.file("home/.xdpfile", "mine")]
        self.assertIn("4 files were copied", self.send(*others))

    def test_a_local_folder_or_pipe_takes_the_name(self):
        target = self.drive / "docs" / "s3cret.txt"
        for make in (Path.mkdir, os.mkfifo):
            make(target)
            body = self.send()
            self.assertIn("1 file was not copied because the name is already taken", body)
            self.assertNotIn("could not", body)
            target.rmdir() if target.is_dir() else target.unlink()

    def test_the_stand_in_is_the_one_the_service_writes(self):
        tree = (ROOT / "crates/clouddrive/src/tree.rs").read_text()
        self.assertIn(f'const STAND_IN: &[u8] = b"{P.STAND_IN.decode()[:-1]}\\n";', tree)

    def test_the_copy_is_made_under_a_name_the_drive_leaves_alone(self):
        links = []
        real = os.link

        def link(temporary, final):
            links.append((Path(temporary), Path(final)))
            real(temporary, final)

        with mock.patch.object(P.os, "link", link):
            self.send()
        [(temporary, final)] = links
        self.assertTrue(temporary.name.startswith(".goutputstream-"), temporary.name)
        self.assertEqual(final, self.drive / "docs" / "s3cret.txt")
        self.assertEqual(temporary.parent, final.parent)

    def test_a_folder_outside_the_drives_is_refused(self):
        beside = self.dir / "Drive2"
        beside.mkdir()
        escape = self.drive / "escape"
        escape.symlink_to(beside)
        for folder in (beside, escape, self.dir):
            with self.subTest(folder=folder.name):
                before = self.left_in(folder)
                self.assertEqual(self.send(to=folder), P.NOT_A_DRIVE_MESSAGE)
                self.assertEqual(self.left_in(folder), before)
        self.assertEqual(self.asked_state, [])

    def test_a_link_to_a_drive_folder_is_followed(self):
        link = self.home / "shortcut"
        link.symlink_to(self.drive / "docs")
        self.send(to=link)
        self.assertEqual(self.asked_state, [str(self.drive / "docs" / "s3cret.txt")])
        self.assertEqual(self.left_in(self.drive / "docs"), ["s3cret.txt"])

    def test_an_existing_name_is_kept(self):
        existing = self.file("Drive/docs/s3cret.txt", "theirs")
        other = self.file("home/b.txt", "b")
        body = self.send(self.source, other)
        self.assertEqual(existing.read_text(), "theirs")
        self.assertEqual(self.left_in(self.drive / "docs"), ["b.txt", "s3cret.txt"])
        self.assertIn("1 file was copied", body)
        self.assertIn("1 file was not copied because the name is already taken", body)
        existing.unlink()
        existing.symlink_to(self.dir / "nowhere")
        self.assertIn("already taken", self.send())
        self.assertFalse((self.dir / "nowhere").exists())

    def test_a_name_that_is_only_online_is_taken_too(self):
        for state in ("online-only", "web-only", "folder"):
            self.known = {str(self.drive / "docs" / "s3cret.txt"): state}
            self.assertIn("already taken", self.send())
            self.assertEqual(self.left_in(self.drive / "docs"), [])

    def test_a_name_that_appears_during_the_copy_is_kept(self):
        real = P.shutil.copyfileobj

        def copy_and_race(source, target):
            real(source, target)
            self.file("Drive/docs/s3cret.txt", "theirs")

        with mock.patch.object(P.shutil, "copyfileobj", copy_and_race):
            self.assertIn("already taken", self.send())
        self.assertEqual((self.drive / "docs" / "s3cret.txt").read_text(), "theirs")
        self.assertEqual(self.left_in(self.drive / "docs"), ["s3cret.txt"])

    def test_a_failed_copy_leaves_no_temporary_file(self):
        unrelated = self.file("Drive/docs/.goutputstream-theirs", "x")

        def broken(_source, target):
            target.write(b"half")
            raise OSError("s3cret")

        with mock.patch.object(P.shutil, "copyfileobj", broken):
            body = self.send()
        self.assertIn("1 file could not be copied", body)
        self.assertNotIn("will upload", body)
        self.assertEqual(self.left_in(self.drive / "docs"), [unrelated.name])
        self.assertEqual(self.source.read_text(), "mine")

    def test_a_source_that_became_a_link_is_not_followed(self):
        secret = self.file("home/other", "private")
        [item] = self.items(self.source)
        self.source.unlink()
        self.source.symlink_to(secret)
        self.chosen = self.drive
        self.bus.calls.clear()
        item.action()
        self.assertIn("could not be copied", self.bus.named("Notify")[0].params[4])
        self.assertEqual(self.left_in(self.drive), ["docs"])

    def test_without_an_answer_about_the_name_nothing_is_copied(self):
        self.known = {str(self.drive / "docs" / "s3cret.txt"):
                      RemoteError("org.freedesktop.DBus.Error.ServiceUnknown")}
        self.assertIn("could not be copied", self.send())
        self.assertEqual(self.left_in(self.drive / "docs"), [])

    def test_a_chooser_that_cannot_open_does_not_break_files(self):
        with mock.patch.object(P, "choose_folder", side_effect=RuntimeError("s3cret")):
            [item] = self.items(self.source)
            item.action()
        self.assertEqual(len(self.bus.named("Notify")), 1)


class SharingWindowTest(unittest.TestCase):
    """The dialog's widgets, with a stand-in for Gtk."""

    def setUp(self):
        self.gtk = mock.MagicMock()
        self.made = {}
        for kind in ("Window", "Label", "Button", "ListBoxRow", "Shortcut"):
            made = self.made[kind] = []

            def make(*_args, _made=made, **kwargs):
                widget = mock.MagicMock()
                widget.options = kwargs
                _made.append(widget)
                return widget

            getattr(self.gtk, kind).side_effect = make

    def window(self, shares):
        return P.SharingWindow(P.Sharing(FILE, shares), self.gtk, mock.Mock())

    def test_the_names_are_plain_text_and_each_row_can_be_read(self):
        self.window([("person", "edit", "<b>Bob</b>")])
        texts = [label.options["label"] for label in self.made["Label"]]
        self.assertIn("a.txt", texts)
        self.assertIn("<b>Bob</b>", texts)
        for label in self.made["Label"]:
            self.assertNotIn("use_markup", label.options)
            label.set_markup.assert_not_called()
        [row] = self.made["ListBoxRow"]
        self.assertTrue(row.options["focusable"])
        row.update_property.assert_called_once_with(
            [self.gtk.AccessibleProperty.LABEL], ["Person \u2014 can edit, <b>Bob</b>"])

    def test_close_and_escape_are_the_only_actions(self):
        window = self.window([("public-link", "view", "")])
        [button] = self.made["Button"]
        self.assertEqual(button.options["label"], "Close")
        [(signal, clicked)] = [call.args for call in button.connect.call_args_list]
        self.assertEqual(signal, "clicked")
        clicked(button)
        window.window.close.assert_called_once_with()
        self.gtk.ShortcutTrigger.parse_string.assert_called_once_with("Escape")
        self.gtk.NamedAction.new.assert_called_once_with("window.close")


class CloudInfo(Info):
    """A Nautilus.FileInfo that takes emblems."""

    def __init__(self, path, **kwargs):
        super().__init__(path, **kwargs)
        self.emblems, self.invalidated = [], 0

    def add_emblem(self, name):
        self.emblems.append(name)

    def invalidate_extension_info(self):
        self.invalidated += 1


class EmblemTest(PluginTest):
    EMBLEMS = {"synced": "object-select-symbolic", "syncing": "view-refresh-symbolic",
               "online-only": "weather-overcast-symbolic", "web-only": "web-browser-symbolic",
               "error": "dialog-warning-symbolic"}

    def setUp(self):
        super().setUp()
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = os.path.join(os.path.realpath(directory.name), "Drive")
        os.mkdir(self.root)
        self.file = self.write("a.txt")
        self.emblems = P.Emblems(self.cloud)

    def write(self, name):
        path = os.path.join(self.root, name)
        Path(path).write_text("x")
        return path

    def files(self, count):
        return [CloudInfo(self.write(f"{index}.txt")) for index in range(count)]

    def states(self):
        return self.bus.named("GetState")

    def answer(self, call, state):
        call.done(self.bus, state if isinstance(state, Exception) else (state,))

    def test_what_is_not_a_cloud_file_has_no_call(self):
        self.start(self.root)
        os.symlink(self.file, os.path.join(self.root, "link"))
        os.mkfifo(os.path.join(self.root, "pipe"))
        self.bus.calls.clear()
        for info in (CloudInfo(self.root + "2/a.txt"), CloudInfo(self.root),
                     CloudInfo(self.root, directory=True),
                     CloudInfo(self.file, scheme="davs"), CloudInfo(None),
                     CloudInfo(os.path.join(self.root, "link")),
                     CloudInfo(os.path.join(self.root, "pipe")),
                     CloudInfo(os.path.join(self.root, "missing"))):
            with self.subTest(path=info.path, scheme=info.scheme):
                self.emblems.update(info)
        self.assertEqual(self.bus.calls, [])

    def test_each_state_has_its_emblem_when_the_answer_arrives(self):
        self.start(self.root)
        for state, emblem in [*self.EMBLEMS.items(), ("folder", None), ("new", None)]:
            with self.subTest(state):
                self.bus.calls.clear()
                info = CloudInfo(self.file)
                self.emblems.update(info)
                [call] = self.bus.calls
                self.assertEqual((call.method, call.params), ("GetState", (self.file,)))
                self.assertEqual(call.flags, self.gio.DBusCallFlags.NO_AUTO_START)
                self.assertGreater(call.timeout, 0)
                self.assertEqual(info.emblems, [])
                self.answer(call, state)
                self.assertEqual(info.emblems, [emblem] if emblem else [])

    def test_files_that_wait_together_each_get_their_emblem(self):
        self.start(self.root)
        first, second = self.files(2)
        self.emblems.update(first)
        self.emblems.update(second)
        one, two = self.states()
        self.answer(two, "error")
        self.answer(one, "synced")
        self.assertEqual((first.emblems, second.emblems),
                         ([self.EMBLEMS["synced"]], [self.EMBLEMS["error"]]))

    def test_the_calls_are_limited_and_the_waiting_files_are_answered(self):
        self.start(self.root)
        infos = self.files(P.MAX_QUERIES * 3)
        for info in infos:
            self.emblems.update(info)
        done = 0
        while done < len(self.states()):
            self.assertLessEqual(len(self.states()) - done, P.MAX_QUERIES)
            # An error frees its place too.
            self.answer(self.states()[done],
                        RemoteError(ERROR + "NotFound") if done == 0 else "synced")
            done += 1
        self.assertEqual(done, len(infos))
        self.assertEqual(sorted(len(info.emblems) for info in infos),
                         [0, *[1] * (len(infos) - 1)])

    def test_the_newest_waiting_file_is_asked_first(self):
        self.start(self.root)
        infos = self.files(3)
        with mock.patch.object(P, "MAX_QUERIES", 1):
            for info in infos:
                self.emblems.update(info)
            self.answer(self.states()[0], "synced")
        self.assertEqual(self.states()[1].params, (infos[2].path,))

    def test_a_file_asked_again_gets_only_the_newest_answer(self):
        self.start(self.root)
        for order in ((0, 1), (1, 0)):
            with self.subTest(order=order):
                self.bus.calls.clear()
                info = CloudInfo(self.file)
                self.emblems.update(info)
                self.emblems.update(info)
                for index in order:
                    self.answer(self.states()[index], ("syncing", "synced")[index])
                self.assertEqual(info.emblems, [self.EMBLEMS["synced"]])

    def test_a_change_or_a_folder_change_outdates_the_pending_query(self):
        for name, change in (
                ("state", lambda: self.bus.emit("ItemStateChanged", self.file, "synced")),
                ("folders", lambda: self.emblems.refresh({self.root}))):
            with self.subTest(name):
                self.start(self.root)
                self.bus.calls.clear()
                info = CloudInfo(self.file)
                self.emblems.update(info)
                change()
                self.assertEqual(info.invalidated, 1)
                self.emblems.update(info)  # as Files does then
                old, new = self.states()
                self.answer(new, "synced")
                self.answer(old, "syncing")
                self.assertEqual(info.emblems, [self.EMBLEMS["synced"]])

    def test_a_change_drops_a_file_that_still_waits(self):
        self.start(self.root)
        first, second = self.files(2)
        with mock.patch.object(P, "MAX_QUERIES", 1):
            self.emblems.update(first)
            self.emblems.update(second)
            self.bus.emit("ItemStateChanged", second.path, "synced")
            self.answer(self.states()[0], "synced")
        self.assertEqual((len(self.states()), second.invalidated), (1, 1))

    def test_a_file_renamed_while_it_waits_gets_no_emblem(self):
        self.start(self.root)
        info = CloudInfo(self.file)
        self.emblems.update(info)
        info.path = self.write("renamed.txt")
        self.answer(self.states()[0], "synced")
        self.assertEqual(info.emblems, [])

    def test_an_error_gives_no_emblem_or_log_line(self):
        self.start(self.root)
        info, log = CloudInfo(self.file), io.StringIO()
        with contextlib.redirect_stderr(log), contextlib.redirect_stdout(log):
            self.emblems.update(info)
            self.answer(self.states()[0], RemoteError(ERROR + "NotFound"))
        self.assertEqual((info.emblems, log.getvalue()), ([], ""))

    def test_a_call_that_cannot_be_made_takes_no_place(self):
        self.start(self.root)
        with mock.patch.object(self.bus, "call", side_effect=RuntimeError("closed")):
            for info in self.files(P.MAX_QUERIES + 1):
                self.emblems.update(info)
        self.emblems.update(CloudInfo(self.file))
        self.assertEqual(len(self.states()), 1)

    def test_an_answer_of_a_service_that_vanished_gives_no_emblem(self):
        self.start(self.root)
        infos = self.files(P.MAX_QUERIES + 1)
        for info in infos:
            self.emblems.update(info)
        self.cloud.vanished(self.bus, P.NAME)
        self.assertEqual([info.invalidated for info in infos], [1] * len(infos))
        self.assertEqual(self.bus.subscriptions, {})
        for call in self.states():
            self.answer(call, "synced")
        self.assertEqual([info.emblems for info in infos], [[]] * len(infos))
        self.assertEqual(len(self.states()), P.MAX_QUERIES)

    def test_a_state_change_invalidates_only_that_file(self):
        self.start(self.root)
        info, other = self.files(2)
        self.emblems.update(info)
        self.emblems.update(other)
        self.assertEqual({(s[0], s[1], s[3]) for s in self.bus.subscriptions.values()},
                         {(":1.7", P.INTERFACE, P.PATH)})
        self.bus.emit("ItemStateChanged", info.path, "syncing")
        self.bus.emit("ItemStateChanged", self.root + "/unseen", "synced")
        self.assertEqual((info.invalidated, other.invalidated), (1, 0))

    def test_files_seen_before_the_folders_are_listed_are_invalidated(self):
        self.cloud.appeared(self.bus, P.NAME, ":1.7")
        inside, outside = CloudInfo(self.file), CloudInfo("/home/ada/a.txt")
        self.emblems.update(inside)
        self.emblems.update(outside)
        self.bus.answer("ListFolders", ([("Mock Drive", self.root)],))
        self.assertEqual((inside.invalidated, outside.invalidated), (1, 0))

    def test_files_outside_the_listed_folders_are_not_kept(self):
        self.cloud.appeared(self.bus, P.NAME, ":1.7")
        self.emblems.update(CloudInfo("/home/ada/early.txt"))
        self.bus.answer("ListFolders", ([("Mock Drive", self.root)],))
        self.emblems.update(CloudInfo("/home/ada/late.txt"))
        self.emblems.update(CloudInfo(self.file))
        self.assertEqual(list(self.emblems.tracked), [self.file])

    def test_a_status_change_reads_the_folders_again(self):
        self.start(self.root)
        info = CloudInfo(self.file)
        self.emblems.update(info)
        self.bus.emit("StatusChanged", "syncing", 1)
        self.bus.answer("ListFolders", ([("Mock Drive", self.root)],))
        self.assertEqual(info.invalidated, 0)
        self.bus.emit("StatusChanged", "up-to-date", 0)
        self.bus.answer("ListFolders", ([],))
        self.assertEqual((info.invalidated, self.cloud.roots), (1, ()))

    def test_the_files_are_pruned_only_when_the_folders_are_new(self):
        # The status changes all through a sync; a scan of the files each time
        # would stall Files.
        other = self.root + "2"
        with mock.patch.object(self.emblems, "prune", wraps=self.emblems.prune) as prune:
            self.start(self.root)  # the first listing
            self.assertEqual(prune.call_count, 1)
            self.emblems.update(CloudInfo(self.file))
            with mock.patch.object(P, "is_below", wraps=P.is_below) as below:
                self.bus.emit("StatusChanged", "syncing", 1)
                self.bus.answer("ListFolders", ([("Mock Drive", self.root)],))
            self.assertEqual((prune.call_count, below.call_count), (1, 0))
            self.bus.emit("StatusChanged", "up-to-date", 0)
            self.bus.answer("ListFolders", ([("Mock Drive", other)],))
            self.assertEqual((prune.call_count, list(self.emblems.tracked)), (2, []))
            # A new service is listed for the first time, also with no folders.
            self.cloud.vanished(self.bus, P.NAME)
            self.start()
            self.assertEqual(prune.call_count, 3)

    def test_only_the_latest_files_are_tracked(self):
        self.start(self.root)
        first, second = self.files(2)
        with mock.patch.object(P, "MAX_TRACKED", 1):
            self.emblems.update(first)
            self.emblems.update(second)
        for call in self.states():
            self.answer(call, "synced")
        self.bus.emit("ItemStateChanged", first.path, "synced")
        self.bus.emit("ItemStateChanged", second.path, "synced")
        self.assertEqual((first.invalidated, second.invalidated), (0, 1))


def load_with_stub_nautilus():
    """The plugin as inside Nautilus, with stand-ins for gi."""
    gi, repository = types.ModuleType("gi"), types.ModuleType("gi.repository")
    gi.require_version, gi.repository = lambda _name, _version: None, repository
    repository.Gio, repository.GLib = mock.Mock(), mock.Mock()
    repository.GObject = types.SimpleNamespace(GObject=type("GObject", (), {}))
    repository.Nautilus = types.SimpleNamespace(
        MenuProvider=type("MenuProvider", (), {}),
        InfoProvider=type("InfoProvider", (), {}),
        OperationResult=types.SimpleNamespace(COMPLETE="complete"))
    with mock.patch.dict(sys.modules, {"gi": gi, "gi.repository": repository}):
        return load_plugin()


class InfoProviderTest(unittest.TestCase):
    def setUp(self):
        self.plugin = load_with_stub_nautilus()
        with mock.patch.object(self.plugin.CLOUD, "watch") as watch:
            self.provider = self.plugin.TunaCloudDriveInfoProvider()
        watch.assert_called_once_with()

    def test_it_completes_at_once_and_adds_the_emblem_later(self):
        # Nautilus cannot be given a handle from Python.
        for name in ("update_file_info_full", "cancel_update"):
            self.assertFalse(hasattr(self.provider, name), name)
        with tempfile.TemporaryDirectory() as root:
            path = os.path.join(root, "a.txt")
            Path(path).write_text("x")
            bus = Connection()
            self.plugin.CLOUD.appeared(bus, self.plugin.NAME, ":1.7")
            bus.answer("ListFolders", ([("Mock Drive", root)],))
            info = CloudInfo(path)
            self.assertEqual(self.provider.update_file_info(info), "complete")
            self.assertEqual(info.emblems, [])
            bus.answer("GetState", ("synced",))
            self.assertEqual(info.emblems, ["object-select-symbolic"])

    def test_it_never_raises(self):
        log = io.StringIO()
        with mock.patch.object(self.plugin.EMBLEMS, "update",
                               side_effect=RuntimeError("s3cret")), \
                contextlib.redirect_stderr(log):
            self.assertEqual(self.provider.update_file_info(None), "complete")
        self.assertNotIn("s3cret", log.getvalue())


class ProviderTest(unittest.TestCase):
    @unittest.skipIf(P.Nautilus is None, "Nautilus typelib not installed")
    def test_provider_builds_nautilus_menu_items(self):
        with mock.patch.object(P.CLOUD, "watch") as watch, \
                mock.patch.object(P.CLOUD, "roots", ("/home/ada/Drive",)):
            provider = P.TunaCloudDriveMenuProvider()
            watch.assert_called_once_with()
            items = provider.get_file_items([Info(FILE)])
            self.assertEqual(provider.get_file_items([None]), [])  # never raises
        self.assertEqual([item.props.label for item in items], MENU)


if __name__ == "__main__":
    unittest.main()
