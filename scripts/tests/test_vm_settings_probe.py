#!/usr/bin/env python3
"""Harness logic of the GNOME Settings panel probe (scripts/lib/
vm_settings_probe.py, #1206): it records every panel it can, says which it
could not, and gates nothing. No GNOME Settings qualification: only the
marlin-vm-autotz leg opens the real panels.
"""
import importlib.machinery
import importlib.util
import itertools
import json
import os
import re
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_guest_agent  # noqa: E402
import vm_settings_probe as probe  # noqa: E402

GUEST = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-settings-probe"
LANE = ROOT / "scripts" / "tuna-vm-lane"


def load(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    loader.exec_module(module)
    return module


guest = load("tuna_vm_settings_probe", GUEST)


class Session:
    """The guest agent and QEMU's monitor of one booted session."""
    def __init__(self, broken=None, failure="open"):
        self.broken, self.failure = broken, failure
        self.calls, self.frames, self.open, self.agents = [], [], None, 0

    def connect(self):
        self.agents += 1
        return self

    def close(self):
        self.agents -= 1

    def frame(self, path):
        self.frames.append((os.path.basename(path), self.open))

    def run(self, action, panel=None, timeout=30):
        self.calls.append((action, panel))
        if action == "settings-close":
            self.open = None
            return {"closed": True}
        if panel == self.broken and action == f"settings-{self.failure}":
            if self.failure == "read":
                raise TimeoutError("guest lifecycle settings-read timed out")
            return {"probe_error": "RuntimeError: Settings exited"}
        if action == "settings-open":
            assert self.open is None, "two panels at once"
            self.open = panel
            return {"pid": 7}
        assert self.open == panel
        return {"nodes": [{"role": "frame", "name": panel}], "settled": True, "gsettings": ["a b c"],
                "names": {"session": {}, "system": {}}}


class Journey(unittest.TestCase):
    def probe(self, session, **kwargs):
        with tempfile.TemporaryDirectory() as out:
            summary = probe.run(session, session.connect, out, **kwargs)
            files = {path.name: json.loads(path.read_text()) for path in Path(out).glob("*.json")}
        self.assertEqual(session.agents, 0)
        self.assertEqual(files.pop("summary.json"), summary)
        return summary, files

    def test_every_panel_is_opened_recorded_photographed_and_closed(self):
        session = Session()
        summary, files = self.probe(session)
        self.assertEqual(list(summary), ["network", "bluetooth", "online-accounts", "sharing", "users", "region",
                                         "updates"])
        self.assertEqual(set(files), {f"{panel}.json" for panel in summary})
        self.assertEqual(files["users.json"]["nodes"][0]["name"], "users")
        self.assertEqual(session.frames, [(f"{panel}.png", panel) for panel in summary])
        self.assertTrue(all(row == {"recorded": True, "nodes": 1, "settled": True} for row in summary.values()))
        self.assertIsNone(session.open)

    def test_a_panel_that_fails_is_named_and_the_others_are_still_recorded(self):
        for failure in ("open", "read"):
            with self.subTest(failure=failure):
                session = Session("sharing", failure)
                summary, files = self.probe(session)
                self.assertFalse(summary["sharing"]["recorded"])
                self.assertRegex(summary["sharing"]["error"], "Settings exited|timed out")
                self.assertEqual([p for p, row in summary.items() if not row["recorded"]], ["sharing"])
                self.assertNotIn("sharing.json", files)
                self.assertIn(("settings-close", None), session.calls[session.calls.index(("settings-open", "sharing")):])

    def test_no_panel_is_opened_past_the_probes_own_time(self):
        session = Session()
        summary, files = self.probe(session, seconds=0)
        self.assertEqual((session.calls, files), ([], {}))
        self.assertTrue(all(row["error"] == "not reached in time" for row in summary.values()))


class Node:
    """An Atspi.Accessible with what the dump reads."""
    def __init__(self, role, name="", children=(), states=(), actions=(), pid=None):
        self.role, self.name, self.children, self.pid = role, name, list(children), pid
        self.states, self.actions = set(states), actions

    def get_role_name(self): return self.role
    def get_name(self): return self.name
    def get_description(self): return ""
    def get_accessible_id(self): return ""
    def get_process_id(self): return self.pid
    def get_child_count(self): return len(self.children)
    def get_child_at_index(self, index): return self.children[index]
    def get_n_actions(self): return len(self.actions)
    def get_action_name(self, index): return self.actions[index]
    def get_action_iface(self): return self if self.actions else None
    def get_state_set(self): return types.SimpleNamespace(
        get_states=lambda: [types.SimpleNamespace(value_nick=state) for state in self.states])


class Guest(unittest.TestCase):
    def test_the_dump_keeps_tree_order_roles_names_states_and_actions(self):
        tree = Node("application", children=[Node("frame", "Users", [
            Node("switch", "Automatic Login", states=("showing", "checked"), actions=("toggle",)),
            Node("dialog", "Hidden")], ("showing",))])
        nodes, truncated = guest.walk(tree, ValueError)
        self.assertFalse(truncated)
        self.assertEqual([(n["depth"], n["role"], n["name"]) for n in nodes],
                         [(0, "application", ""), (1, "frame", "Users"), (2, "switch", "Automatic Login"),
                          (2, "dialog", "Hidden")])
        self.assertEqual((nodes[2]["states"], nodes[2]["actions"]), (["checked", "showing"], ["toggle"]))

    def test_a_tree_past_the_bound_is_cut_and_says_so(self):
        nodes, truncated = guest.walk(Node("list", children=[Node("item")] * 9), ValueError, limit=4)
        self.assertEqual((len(nodes), truncated), (4, True))

    def test_a_node_that_goes_away_does_not_lose_the_rest(self):
        gone = Node("row")
        gone.get_role_name = mock.Mock(side_effect=ValueError)
        nodes, _ = guest.walk(Node("list", children=[gone, Node("row", "kept")]), ValueError)
        self.assertEqual([n["name"] for n in nodes], ["", "kept"])

    def test_the_dump_waits_until_the_window_stops_changing(self):
        window = [{"role": "frame", "depth": 1}]
        root = [{"role": "application", "depth": 0}]
        trees = itertools.chain([([], False), (root, False), (root + window, False)],
                                itertools.repeat((root + window + [{"role": "row"}], False)))
        clock = iter(range(100))
        with mock.patch.object(guest.time, "sleep"), \
                mock.patch.object(guest.time, "monotonic", side_effect=lambda: next(clock)):
            result = guest.settle(lambda: next(trees), 60)
        self.assertEqual((len(result["nodes"]), result["settled"]), (3, True))

    def test_a_window_that_never_settles_is_recorded_as_such(self):
        count, clock = iter(range(1000)), iter(range(1000))
        with mock.patch.object(guest.time, "sleep"), \
                mock.patch.object(guest.time, "monotonic", side_effect=lambda: next(clock)):
            result = guest.settle(lambda: ([{"role": "application"}, {"n": next(count)}], False), 10)
        self.assertFalse(result["settled"])
        self.assertTrue(result["nodes"])

    def test_no_window_is_a_failure_not_an_empty_record(self):
        clock = iter(range(1000))
        with mock.patch.object(guest.time, "sleep"), \
                mock.patch.object(guest.time, "monotonic", side_effect=lambda: next(clock)), \
                self.assertRaisesRegex(RuntimeError, "no window"):
            guest.settle(lambda: ([], False), 10)

    def test_panels_match_the_lane_and_the_settings_51_layout(self):
        self.assertEqual(tuple(guest.PANELS), probe.PANELS)
        # tests/settings holds GNOME 51's own panel sources.
        items = json.loads((ROOT / "tests/settings/gnome51-control-center-items.json").read_text())["items"]
        sources = {item["source"] for item in items}
        for panel, (name, *page) in guest.PANELS.items():
            folder = "/".join(["panels", name, *page]) + "/"
            self.assertTrue(any(source.startswith(folder) for source in sources), panel)
        self.assertIn(("panels/system/cc-system-panel.blp", "S_oftware Updates"),
                      {(item["source"], item["text"]) for item in items})

    def test_an_unknown_panel_is_refused(self):
        with self.assertRaises(ValueError):
            guest.open_panel("wellbeing; reboot")


class Wiring(unittest.TestCase):
    def test_the_agent_runs_the_probe_itself(self):
        actor = vm_guest_agent.GuestAgent.__new__(vm_guest_agent.GuestAgent)
        actor.poisoned, actor.pending_guest_pid, actor.guest_exec_state = False, None, "none"
        started = []

        def command(name, **kwargs):
            if name == "guest-exec":
                started.append((kwargs["path"], kwargs["arg"]))
                return {"pid": 5}
            return {"exited": True, "exitcode": 0, "out-data": "e30="}
        with mock.patch.object(actor, "command", side_effect=command):
            actor.run("settings-open", "users")
        self.assertEqual(started, [("/usr/libexec/tuna-vm-settings-probe", ["settings-open", "users"])])

    def test_the_fixture_image_installs_the_probe(self):
        image = (GUEST.parent / "Containerfile").read_text()
        self.assertIn("COPY packaging/marlin/vm-lane/tuna-vm-settings-probe /usr/libexec/tuna-vm-settings-probe", image)
        self.assertIn("/usr/libexec/tuna-vm-settings-probe", image.split("chmod 0755", 1)[1].split("&&", 1)[0])
        self.assertTrue(os.access(GUEST, os.X_OK))

    def test_the_lane_records_no_assertion_and_reports_a_boot_that_failed(self):
        lane = load("tuna_vm_lane_settings", LANE)
        body = re.search(r"(?s)def settings_probe_lane\(.*?\n(?=\n\ndef )", LANE.read_text()).group(0)
        self.assertNotIn("assertions", body)
        vm = mock.Mock()
        with tempfile.TemporaryDirectory() as out, \
                mock.patch.object(lane, "boot", return_value=(vm, "qmp", os.path.join(out, "serial"), True, "qga")), \
                mock.patch.object(lane.baseline, "Qmp"), \
                mock.patch.object(lane, "gdm_login", side_effect=RuntimeError("no greeter")):
            args = types.SimpleNamespace(out=out, disk="disk.raw", timeout=5, require_kvm=True, meta=["commit=abc"])
            with self.assertRaises(SystemExit) as stopped:
                lane.settings_probe_lane(args)
            manifest = json.loads(Path(out, "manifest.json").read_text())
            self.assertFalse(Path(out, "assertions.txt").exists())
        self.assertIn("no greeter", str(stopped.exception))
        self.assertEqual((manifest["gating"], manifest["error"], manifest["commit"]),
                         (False, "RuntimeError: no greeter", "abc"))
        vm.terminate.assert_called_once()


if __name__ == "__main__":
    unittest.main()
