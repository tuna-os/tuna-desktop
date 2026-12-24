#!/usr/bin/env python3
"""G-SEARCH-PROVIDER-SETTINGS's fixtures: the stub's identities and the order check.

The stub runs here with a stand-in for PyGObject, so no bus is needed; the
order check is the shell function the gate itself calls.
"""
import contextlib
import io
import json
import re
import runpy
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
STUB = ROOT / "scripts/lib/tuna-search-provider-stub.py"
PART = ROOT / "scripts/lib/tuna-gtk-shell-proof-part-1.sh"
FIRST, SECOND = "Quarterly Report.odt", "Second Report.odt"


def run_stub(*args):
    """Run the stub; return its bus name, object path, a method caller and its output."""
    seen = {}

    class Connection:
        def register_object(self, path, _info, method_call, *_):
            seen.update(path=path, method_call=method_call)

    def own_name(_bus, name, _flags, on_bus, on_name, _lost):
        seen["name"] = name
        on_bus(Connection(), name)
        on_name(Connection(), name)

    gio = types.SimpleNamespace(
        BusType=types.SimpleNamespace(SESSION=0), BusNameOwnerFlags=types.SimpleNamespace(NONE=0),
        DBusNodeInfo=types.SimpleNamespace(new_for_xml=lambda _: types.SimpleNamespace(interfaces=[None])),
        bus_own_name=own_name)
    glib = types.SimpleNamespace(
        Variant=lambda _signature, value: value,
        MainLoop=lambda: types.SimpleNamespace(run=lambda: None))
    repository = types.ModuleType("gi.repository")
    repository.Gio, repository.GLib = gio, glib
    modules = {"gi": types.ModuleType("gi"), "gi.repository": repository}
    output = io.StringIO()
    with mock.patch.dict(sys.modules, modules), mock.patch.object(sys, "argv", [str(STUB), *args]), \
            contextlib.redirect_stdout(output):
        runpy.run_path(str(STUB), run_name="__main__")

    def call(method, *params):
        replies = []
        seen["method_call"](None, None, None, None, method, types.SimpleNamespace(unpack=lambda: params),
                            types.SimpleNamespace(return_value=replies.append))
        return replies[0]

    return seen["name"], seen["path"], call, output.getvalue()


class StubIdentity(unittest.TestCase):
    def check(self, args, name, path, title):
        with tempfile.TemporaryDirectory() as directory:
            marker = Path(directory, "marker")
            got_name, got_path, call, output = run_stub(str(marker), *args)
            self.assertEqual((got_name, got_path), (name, path))
            self.assertIn("ready", output)
            self.assertEqual(call("GetInitialResultSet", ["report"]), (["doc-1"],))
            self.assertEqual(call("GetInitialResultSet", ["other"]), ([],))
            metas = call("GetResultMetas", ["doc-1"])[0]
            self.assertEqual([meta["name"] for meta in metas], [title])
            call("ActivateResult", "doc-1", ["report"], 0)
            self.assertEqual(marker.read_text(), "activate doc-1 report\n")

    def test_marker_alone_keeps_the_default_identity(self):
        self.check([], "org.tuna.ProbeSearch", "/org/tuna/ProbeSearch", FIRST)

    def test_a_second_identity_is_given_by_arguments(self):
        self.check(["org.tuna.ProbeSearchTwo", "/org/tuna/ProbeSearchTwo", SECOND],
                   "org.tuna.ProbeSearchTwo", "/org/tuna/ProbeSearchTwo", SECOND)


class ResultOrder(unittest.TestCase):
    def ordered(self, *nodes):
        """Whether the gate's own check finds FIRST above SECOND in a dump of NODES."""
        function = re.search(r"^provider_result_above\(\) \{\n.*?^\}\n", PART.read_text(), re.M | re.S)
        self.assertIsNotNone(function, "part 1 has no provider_result_above")
        with tempfile.TemporaryDirectory() as directory:
            dump = Path(directory, "dump.json")
            dump.write_text(json.dumps(nodes))
            ran = subprocess.run(["sh", "-c", f'{function[0]}\nprovider_result_above "$@"', "sh", dump, FIRST, SECOND],
                                 capture_output=True, text=True)
        self.assertEqual(ran.stderr, "")
        return ran.returncode == 0

    @staticmethod
    def node(name, y, showing=True, height=40, role="button"):
        return {"role": role, "name": name, "showing": showing, "bounds": [10, y, 300, height]}

    def test_the_right_order_is_accepted(self):
        for role in ("button", "push button"):
            self.assertTrue(self.ordered(self.node(FIRST, 100, role=role), self.node(SECOND, 150, role=role)))

    def test_the_tree_order_does_not_matter(self):
        self.assertTrue(self.ordered(self.node(SECOND, 150), self.node(FIRST, 100)))

    def test_the_reversed_order_is_rejected(self):
        self.assertFalse(self.ordered(self.node(FIRST, 150), self.node(SECOND, 100)))

    def test_overlapping_rows_are_rejected(self):
        self.assertFalse(self.ordered(self.node(FIRST, 100), self.node(SECOND, 120)))

    def test_a_missing_result_is_rejected(self):
        self.assertFalse(self.ordered(self.node(FIRST, 100)))
        self.assertFalse(self.ordered(self.node(SECOND, 100)))
        self.assertFalse(self.ordered())

    def test_a_hidden_or_unplaced_result_is_rejected(self):
        self.assertFalse(self.ordered(self.node(FIRST, 100), self.node(SECOND, 150, showing=False)))
        self.assertFalse(self.ordered(self.node(FIRST, 0, height=0), self.node(SECOND, 150)))
        self.assertFalse(self.ordered(self.node(FIRST, 100), {**self.node(SECOND, 150), "bounds": None}))


if __name__ == "__main__":
    unittest.main()
