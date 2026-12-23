#!/usr/bin/env python3
"""Unit tests for the Nautilus Tailscale plugin against a fake LocalAPI.

share/nautilus-python/extensions/tuna-tailscale.py talks to a fake
tailscaled (scripts/lib/tuna_localapi_fake.py) on a temporary Unix socket:
file targets, the file-put request, the drive/shares requests, and the
gating that keeps the menus away (extension off, no socket, no capability,
daemon not answering). It needs no Nautilus; where PyGObject and the
Nautilus typelib are installed, the provider class is checked too.

TUNA_NAUTILUS_TAILSCALE_PLUGIN names another copy of the plugin to test
(check-release-package runs this against the packaged one).
"""

import importlib.machinery
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import tuna_localapi_fake as fake  # noqa: E402

PLUGIN = Path(os.environ.get("TUNA_NAUTILUS_TAILSCALE_PLUGIN")
              or ROOT / "share/nautilus-python/extensions/tuna-tailscale.py")


def load_plugin():
    loader = importlib.machinery.SourceFileLoader("tuna_tailscale_plugin", str(PLUGIN))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


P = load_plugin()


class NotifyTest(unittest.TestCase):
    """notify() against a stand-in session bus (no PyGObject needed)."""

    BODY = "<b>R&amp;D</b> \"it's\".pdf sent over Tailscale."

    def sent_body(self, capabilities):
        calls = {}

        def call_sync(_name, _path, _interface, method, params, *_rest):
            calls[method] = params
            if method == "GetCapabilities":
                if isinstance(capabilities, Exception):
                    raise capabilities
                return mock.Mock(unpack=lambda: (capabilities,))
            return None

        gio, glib = mock.Mock(), mock.Mock()
        gio.bus_get_sync.return_value.call_sync = call_sync
        glib.Variant = lambda _signature, value: value
        with mock.patch.object(P, "Gio", gio), mock.patch.object(P, "GLib", glib):
            P.notify("Sent to <Ada>", self.BODY)
        summary, body = calls["Notify"][3:5]
        self.assertEqual(summary, "Sent to <Ada>")
        return body

    def test_a_server_that_reads_markup_gets_the_body_escaped(self):
        self.assertEqual(self.sent_body(["actions", "body-markup"]),
                         "&lt;b&gt;R&amp;amp;D&lt;/b&gt; \"it's\".pdf sent over Tailscale.")

    def test_any_other_server_gets_the_body_as_it_is(self):
        self.assertEqual(self.sent_body(["actions", "body"]), self.BODY)
        self.assertEqual(self.sent_body(RuntimeError("no answer")), self.BODY)


class PluginTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="tuna-nts-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.sock = str(self.tmp / "tailscaled.sock")
        env = mock.patch.dict(os.environ, {"TUNA_TAILSCALE_SOCKET": self.sock})
        env.start()
        self.addCleanup(env.stop)
        self.enabled = [P.EXTENSION_ID]
        for name, value in (("enabled_extensions", lambda: list(self.enabled)),
                            ("notify", self.record_notification)):
            patcher = mock.patch.object(P, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        self.notifications = []
        P.STATE.invalidate()
        self.api = fake.FakeLocalAPI(self.sock).__enter__()
        self.addCleanup(self.api.__exit__, None, None, None)
        self.api.targets = [fake.node("nB", "beta"), fake.node("nA", "Alpha"),
                            fake.node("nC", "gamma", online=False)]
        self.file = self.tmp / "report final.pdf"
        self.file.write_bytes(b"%PDF " + bytes(range(256)) * 300)
        self.folder = self.tmp / "My Photos-2026"
        self.folder.mkdir()

    def record_notification(self, summary, body):
        self.notifications.append((summary, body))

    def items(self, *paths):
        P.STATE.invalidate()
        return P.items_for([str(p) for p in paths])

    # -- parsing -------------------------------------------------------------

    def test_targets_are_online_nodes_sorted_by_name(self):
        answer = json.loads(json.dumps(self.api.targets))
        answer.append({"Node": {"StableID": "nD", "Name": "delta.tailnet.ts.net."}})
        self.assertEqual(P.file_targets(answer),
                         [("nA", "Alpha"), ("nB", "beta"), ("nD", "delta")])
        self.assertEqual(P.file_targets(None), [])

    def test_capabilities_read_capmap_and_legacy_list(self):
        status = {"Self": {"CapMap": {"drive:share": None}, "Capabilities": ["x"]}}
        self.assertEqual(P.capabilities(status), {"drive:share", "x"})
        self.assertEqual(P.capabilities({}), set())

    def test_share_names_are_what_tailscaled_accepts(self):
        self.assertEqual(P.share_name("/home/u/My Photos-2026", set()), "my_photos_2026")
        self.assertEqual(P.share_name("/home/u/Ünïcode/", set()), "n_code")
        self.assertEqual(P.share_name("/home/u/---", set()), "folder")
        self.assertEqual(P.share_name("/x/docs", {"docs", "docs_2"}), "docs_3")

    # -- send ------------------------------------------------------------------

    def test_send_menu_lists_online_targets(self):
        [menu] = self.items(self.file)
        self.assertEqual(menu.label, "Send to Tailscale Device")
        self.assertEqual([c.label for c in menu.children], ["Alpha", "beta"])

    def test_put_streams_the_file_to_the_target(self):
        [menu] = self.items(self.file)
        thread = menu.children[0].action()
        thread.join(10)
        method, path, headers, body = self.api.requests[-1]
        self.assertEqual(method, "PUT")
        self.assertEqual(path, "/localapi/v0/file-put/nA/report%20final.pdf")
        self.assertEqual(headers["Host"], "local-tailscaled.sock")
        self.assertEqual(int(headers["Content-Length"]), self.file.stat().st_size)
        self.assertNotIn("Transfer-Encoding", headers)
        self.assertEqual(body, self.file.read_bytes())
        self.assertEqual(self.notifications, [("Sent to Alpha", "report final.pdf sent over Tailscale.")])

    def test_send_failure_is_reported(self):
        P.send_files("nA", "Alpha", [str(self.file), str(self.tmp / "gone")])
        self.assertEqual(len(self.notifications), 1)
        self.assertEqual(self.notifications[0][0], "Could not send to Alpha")
        self.assertIn("gone", self.notifications[0][1])

    def test_capability_without_targets_shows_an_insensitive_row(self):
        self.api.targets = []
        [menu] = self.items(self.file)
        [row] = menu.children
        self.assertEqual((row.label, row.action, row.children), ("No Devices Online", None, None))

    def test_no_send_menu_without_file_sharing(self):
        del self.api.caps[fake.CAP_FILE_SHARING]
        self.assertEqual(self.items(self.file), [])

    def test_no_send_menu_for_folders_or_mixed_selections(self):
        self.assertNotIn("Send to Tailscale Device", [i.label for i in self.items(self.folder)])
        self.assertEqual(self.items(self.file, self.folder), [])
        self.assertEqual(P.items_for([str(self.file), None]), [])

    # -- share -----------------------------------------------------------------

    def test_share_puts_name_and_path(self):
        self.api.shares = [{"name": "my_photos_2026", "path": "/elsewhere", "who": "u"}]
        [item] = self.items(self.folder)
        self.assertEqual(item.label, "Share on Tailnet")
        item.action().join(10)
        method, path, headers, body = self.api.requests[-1]
        self.assertEqual((method, path), ("PUT", "/localapi/v0/drive/shares"))
        self.assertEqual(json.loads(body), {"name": "my_photos_2026_2", "path": str(self.folder)})
        self.assertEqual(self.notifications[-1][0], "Shared on tailnet")
        # The cache was dropped: the folder now offers Stop Sharing.
        [item] = P.items_for([str(self.folder)])
        self.assertEqual(item.label, "Stop Sharing on Tailnet")

    def test_unshare_deletes_with_the_raw_name(self):
        self.api.shares = [{"name": "photos", "path": str(self.folder), "who": "u"}]
        [item] = self.items(self.folder)
        self.assertEqual(item.label, "Stop Sharing on Tailnet")
        item.action().join(10)
        method, path, headers, body = self.api.requests[-1]
        self.assertEqual((method, path, body), ("DELETE", "/localapi/v0/drive/shares", b"photos"))
        self.assertEqual(self.api.shares, [])
        self.assertEqual(self.notifications, [])

    def test_share_failure_is_reported(self):
        P.share("/does/not/exist", set())
        self.assertEqual(self.notifications[-1][0], "Could not share on tailnet")

    def test_no_share_menu_without_drive_share(self):
        del self.api.caps[fake.CAP_DRIVE_SHARE]
        self.assertEqual(self.items(self.folder), [])

    def test_no_share_menu_for_several_folders(self):
        other = self.tmp / "other"
        other.mkdir()
        self.assertEqual(self.items(self.folder, other), [])

    # -- gating ----------------------------------------------------------------

    def test_nothing_while_the_extension_is_off(self):
        self.enabled = ["org.tuna.extensions.Valent"]
        self.assertEqual(self.items(self.file), [])
        self.assertEqual(self.items(self.folder), [])
        self.assertEqual(self.api.requests, [])

    def test_settings_errors_count_as_off(self):
        with mock.patch.object(P, "enabled_extensions", side_effect=RuntimeError("no schema")):
            self.assertEqual(self.items(self.file), [])

    def test_nothing_without_the_socket(self):
        self.api.__exit__(None, None, None)
        self.assertFalse(os.path.exists(self.sock))
        self.assertEqual(self.items(self.file), [])
        self.assertEqual(self.items(self.folder), [])

    def test_nothing_while_tailscale_is_stopped(self):
        self.api.backend_state = "Stopped"
        self.assertEqual(self.items(self.file), [])
        self.assertEqual(self.items(self.folder), [])

    def test_a_daemon_that_does_not_answer_costs_one_short_wait(self):
        self.api.hang = True
        started = time.monotonic()
        self.assertEqual(self.items(self.file), [])
        self.assertLess(time.monotonic() - started, 2.0)
        started = time.monotonic()
        self.assertEqual(P.items_for([str(self.file)]), [])  # cached
        self.assertLess(time.monotonic() - started, 0.05)

    def test_answers_are_cached(self):
        self.items(self.file)
        count = len(self.api.requests)
        P.items_for([str(self.file)])
        P.items_for([str(self.folder)])
        self.assertEqual(len(self.api.requests), count)


class SettingsTest(unittest.TestCase):
    """enabled_extensions() against the real schema, in a child process so
    GSettings picks up a private schema dir and the memory backend."""

    def run_child(self, schema_dir, enabled):
        code = ("import importlib.machinery as m, importlib.util as u\n"
                f"l = m.SourceFileLoader('p', {str(PLUGIN)!r})\n"
                "p = u.module_from_spec(u.spec_from_loader('p', l)); l.exec_module(p)\n"
                "print(p.extension_enabled())\n")
        if enabled is not None:
            code = ("from gi.repository import Gio\n"
                    f"Gio.Settings.new('org.tuna.shell.extensions').set_strv('enabled-extensions', {enabled!r})\n"
                    + code)
        env = dict(os.environ, GSETTINGS_BACKEND="memory", GSETTINGS_SCHEMA_DIR=schema_dir,
                   XDG_DATA_DIRS=schema_dir)
        out = subprocess.run([sys.executable, "-c", code], env=env, capture_output=True,
                             text=True, timeout=30)
        self.assertEqual(out.returncode, 0, out.stderr)
        return out.stdout.strip()

    @unittest.skipUnless(importlib.util.find_spec("gi") and shutil.which("glib-compile-schemas"),
                         "PyGObject and glib-compile-schemas required")
    def test_reads_tuna_shell_extensions(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(self.run_child(tmp, None), "False")  # no schema
            shutil.copy(ROOT / "share/glib-2.0/schemas/org.tuna.shell.gschema.xml", tmp)
            subprocess.run(["glib-compile-schemas", tmp], check=True)
            self.assertEqual(self.run_child(tmp, None), "False")  # default []
            self.assertEqual(self.run_child(tmp, [P.EXTENSION_ID]), "True")


class ProviderTest(unittest.TestCase):
    @unittest.skipIf(P.Nautilus is None, "Nautilus typelib not installed")
    def test_provider_builds_nautilus_menu_items(self):
        class Info:
            def __init__(self, path):
                self.path = path

            def get_location(self):
                return P.Gio.File.new_for_path(self.path)

        with tempfile.NamedTemporaryFile() as f, \
                mock.patch.object(P, "items_for", return_value=[
                    P.Item("TunaTailscale::SendMenu", "Send to Tailscale Device", children=[
                        P.Item("TunaTailscale::Send::n1", "alpha", action=lambda: None),
                        P.Item("TunaTailscale::NoDevices", "No Devices Online")])]) as items_for:
            [top] = P.TunaTailscaleMenuProvider().get_file_items([Info(f.name)])
            items_for.assert_called_once_with([f.name])
        self.assertEqual(top.props.label, "Send to Tailscale Device")
        self.assertIsNotNone(top.props.menu)


if __name__ == "__main__":
    unittest.main()
