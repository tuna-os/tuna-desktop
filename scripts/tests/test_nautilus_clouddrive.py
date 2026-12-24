#!/usr/bin/env python3
"""Unit tests for the Nautilus cloud drive plugin on a stand-in bus.

share/nautilus-python/extensions/tuna-clouddrive.py adds Open in Browser and
Copy Link to files below a cloud folder. A fake connection stands in for
org.tuna.CloudDrive here, so this needs neither PyGObject nor Nautilus. The
real service, over a mock remote, is in crates/clouddrive/tests/contract.rs.
"""

import contextlib
import importlib.machinery
import importlib.util
import io
from pathlib import Path
import types
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
PLUGIN = ROOT / "share/nautilus-python/extensions/tuna-clouddrive.py"
URL = "https://drive.example/file/d/s3cret/view"
FILE = "/home/ada/Drive/docs/a.txt"
LABELS = ["Open in Browser", "Copy Link"]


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

    def call(self, name, path, interface, method, params, reply, flags, timeout, _cancel, done):
        self.calls.append(types.SimpleNamespace(
            name=name, path=path, interface=interface, method=method, params=params,
            flags=flags, timeout=timeout, done=done))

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

    def __init__(self, path, scheme="file", directory=False):
        self.path, self.scheme, self.directory = path, scheme, directory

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
        return [item.label for item in P.items_for([P.cloud_path(i) for i in infos], self.cloud)]

    def click(self, label):
        [item] = [i for i in P.items_for([FILE], self.cloud) if i.label == label]
        item.action()


class MenuTest(PluginTest):
    def test_one_file_below_a_cloud_folder_has_both_items(self):
        self.start("/home/ada/Other", "/home/ada/Drive")
        self.assertEqual(self.labels(Info(FILE)), LABELS)
        self.assertEqual(self.labels(Info("/home/ada/Drive/Ünï <b>.gdoc")), LABELS)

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
        old = self.bus.calls[-1]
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
        self.assertEqual(self.labels(Info(FILE)), LABELS)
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


class ProviderTest(unittest.TestCase):
    @unittest.skipIf(P.Nautilus is None, "Nautilus typelib not installed")
    def test_provider_builds_nautilus_menu_items(self):
        with mock.patch.object(P.CLOUD, "watch") as watch, \
                mock.patch.object(P.CLOUD, "roots", ("/home/ada/Drive",)):
            provider = P.TunaCloudDriveMenuProvider()
            watch.assert_called_once_with()
            items = provider.get_file_items([Info(FILE)])
            self.assertEqual(provider.get_file_items([None]), [])  # never raises
        self.assertEqual([item.props.label for item in items], LABELS)


if __name__ == "__main__":
    unittest.main()
