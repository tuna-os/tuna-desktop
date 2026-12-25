#!/usr/bin/env python3
"""Unit tests for the Nautilus cloud drive plugin on a stand-in bus.

share/nautilus-python/extensions/tuna-clouddrive.py adds Open in Browser,
Copy Link, Version History and Sharing to files below a cloud folder. A fake connection stands in for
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
MENU = [*LABELS, HISTORY, SHARING]
ERROR = "org.tuna.CloudDrive.Error."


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
