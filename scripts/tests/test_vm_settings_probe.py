#!/usr/bin/env python3
"""Harness logic of the GNOME Settings panel probe (scripts/lib/
vm_settings_probe.py, #1206): it records every panel it can, says which it
could not, and gates nothing. No GNOME Settings qualification: only the
marlin-vm-autotz leg opens the real panels.
"""
import contextlib
import importlib.machinery
import importlib.util
import io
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
NO_NAMES = {bus: {"owners": {}, "activatable": []} for bus in ("session", "system")}


@contextlib.contextmanager
def step_log(actions=False):
    """What a CI step would print. The unit tests run in GitHub Actions too,
    where an uncaptured notice would annotate their own job."""
    said = io.StringIO()
    with mock.patch.dict(os.environ, {"GITHUB_ACTIONS": "true" if actions else "false"}), \
            contextlib.redirect_stdout(said):
        yield said


def node(role, name="", depth=0, states=("showing",), actions=(), id="", extents=None):
    return {"depth": depth, "role": role, "name": name, "description": "", "id": id, "states": sorted(states),
            "actions": list(actions), **({} if extents is None else {"extents": extents})}


# The Region page's Formats row as the guest records it, and where its window is.
FORMATS_ROW = node("button", "Formats", 1, id="formats_row", extents=[300, 200, 400, 50])
WINDOW = [100, 50, 1000, 700]
# What a run records, in order: every panel, and Region's Formats chooser after it.
RECORDS = ["network", "bluetooth", "online-accounts", "sharing", "users", "region", "region-formats", "updates",
           "printers"]


def reading(*nodes, names=NO_NAMES, **kwargs):
    return {"nodes": list(nodes), "settled": True, "truncated": False, "gsettings": ["org.secret key 'value'"],
            "names": names, **kwargs}


class Session:
    """The guest agent and QEMU's monitor of one booted session."""
    def __init__(self, broken=None, failure="open"):
        self.broken, self.failure = broken, failure
        self.calls, self.frames, self.open, self.agents = [], [], None, 0
        self.clicks, self.chooser = [], False

    def connect(self):
        self.agents += 1
        return self

    def close(self):
        self.agents -= 1

    def frame(self, path):
        self.frames.append((os.path.basename(path), self.open))

    def click(self, x, y):
        self.clicks.append((x, y, self.open))
        self.chooser = True

    def run(self, action, panel=None, timeout=30):
        self.calls.append((action, panel))
        if action == "settings-close":
            self.open, self.chooser = None, False
            return {"closed": True}
        if action == "settings-window":
            if self.broken == "region-formats":
                return {"probe_error": "RuntimeError: GNOME Settings does not hold the focus"}
            return {"rect": WINDOW}
        if panel == self.broken and action == f"settings-{self.failure}":
            if self.failure == "read":
                raise TimeoutError("guest lifecycle settings-read timed out")
            return {"probe_error": "RuntimeError: Settings exited"}
        if action == "settings-open":
            assert self.open is None, "two panels at once"
            self.open = panel
            return {"pid": 7}
        assert self.open == panel
        return self.reading(panel)

    def reading(self, panel):
        row = [FORMATS_ROW] if panel == "region" else []
        chooser = [node("list item", "Deutschland", 2)] if self.chooser else []
        return reading(node("frame", panel), *row, *chooser)


class Journey(unittest.TestCase):
    def probe(self, session, actions=False, **kwargs):
        with tempfile.TemporaryDirectory() as out, step_log(actions) as said:
            summary = probe.run(session, session.connect, out, **kwargs)
            self.texts = {path.name: path.read_text() for path in Path(out).glob("*.txt")}
            self.log = said.getvalue().splitlines()
            self.notices = [line for line in self.log if line.startswith("::")]
            files = {path.name: json.loads(path.read_text()) for path in Path(out).glob("*.json")}
        self.assertEqual(session.agents, 0)
        self.assertEqual(files.pop("summary.json"), summary)
        return summary, files

    def test_every_panel_is_opened_recorded_photographed_and_closed(self):
        session = Session()
        summary, files = self.probe(session)
        self.assertEqual(list(summary), RECORDS)
        self.assertEqual(set(files), {f"{panel}.json" for panel in summary})
        self.assertEqual(files["users.json"]["nodes"][0]["name"], "users")
        self.assertEqual(session.frames,
                         [(f"{panel}.png", panel.removesuffix("-formats")) for panel in summary])
        self.assertTrue(all(row["recorded"] for row in summary.values()))
        self.assertEqual(summary["printers"], {"recorded": True, "nodes": 1, "settled": True})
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

    def test_one_click_on_the_formats_row_records_its_chooser_and_settings_is_closed(self):
        session = Session()
        summary, files = self.probe(session)
        # The window's origin plus the row's own centre.
        self.assertEqual(session.clicks, [(600, 275, "region")])
        self.assertEqual(summary["region-formats"], {"recorded": True, "nodes": 3, "settled": True})
        self.assertEqual(files["region-formats.json"]["nodes"][-1]["name"], "Deutschland")
        self.assertNotIn("Deutschland", json.dumps(files["region.json"]))
        self.assertIn('2 list item "Deutschland" [showing]', self.texts["region-formats.txt"])
        after = session.calls[session.calls.index(("settings-window", None)):]
        self.assertEqual(after[:3], [("settings-window", None), ("settings-read", "region"), ("settings-close", None)])

    def test_a_formats_chooser_that_cannot_be_recorded_loses_nothing_else(self):
        def no_row(session):
            session.reading = lambda panel: reading(node("frame", panel))

        def no_change(session):
            session.click = lambda x, y: session.clicks.append((x, y, session.open))

        def no_window(session):
            session.broken = "region-formats"
        for name, breaks, says, clicks in (("row", no_row, "Formats", 0), ("change", no_change, "changed nothing", 1),
                                           ("window", no_window, "focus", 0)):
            with self.subTest(name):
                session = Session()
                breaks(session)
                summary, files = self.probe(session)
                self.assertEqual([p for p, row in summary.items() if not row["recorded"]], ["region-formats"])
                self.assertIn(says, summary["region-formats"]["error"])
                self.assertEqual(len(session.clicks), clicks)
                self.assertIn("region.json", files)
                self.assertIsNone(session.open)

    def test_no_click_is_made_when_region_was_not_recorded(self):
        session = Session("region", "read")
        summary, _ = self.probe(session)
        self.assertEqual(session.clicks, [])
        self.assertEqual([p for p, row in summary.items() if not row["recorded"]], ["region", "region-formats"])

    def test_no_panel_is_opened_past_the_probes_own_time(self):
        session = Session()
        summary, files = self.probe(session, seconds=0)
        self.assertEqual((session.calls, files), ([], {}))
        self.assertTrue(all(row["error"] == "not reached in time" for row in summary.values()))

    def test_each_digest_is_saved_logged_and_noticed_once(self):
        self.probe(Session(), actions=True)
        self.assertEqual(set(self.texts), {f"{panel}.txt" for panel in RECORDS})
        self.assertIn('0 frame "users" [showing]\n', self.texts["users.txt"])
        self.assertIn('settings-probe users: 0 frame "users" [showing]', self.log)
        self.assertEqual([line.split("::")[1] for line in self.notices],
                         [f"notice title=settings-probe {panel}" for panel in RECORDS])
        # GitHub keeps ten notices of one step.
        self.assertLessEqual(len(self.notices), 10)
        self.assertIn('%0A0 frame "users" [showing]', self.notices[4])

    def test_outside_github_actions_there_is_no_notice(self):
        self.probe(Session())
        self.assertEqual(self.notices, [])
        self.assertEqual(len(self.texts), len(RECORDS))

    def test_an_unrecorded_panel_has_a_notice_with_its_error(self):
        self.probe(Session("sharing"), actions=True)
        self.assertEqual(len(self.notices), len(RECORDS))
        self.assertEqual(self.notices[3], "::notice title=settings-probe sharing::"
                                          "not recorded: ProbeError: RuntimeError: Settings exited")
        self.assertNotIn("sharing.txt", self.texts)

    def test_a_digest_that_fails_loses_neither_its_json_nor_the_other_panels(self):
        session = Session()
        recorded = session.reading
        session.reading = lambda panel: dict(recorded(panel), names=None if panel == "sharing" else NO_NAMES)
        summary, files = self.probe(session, actions=True)
        self.assertTrue(all(row["recorded"] for row in summary.values()))
        self.assertIn("TypeError", summary["sharing"]["digest_error"])
        self.assertEqual(len(files), len(RECORDS))
        self.assertEqual(set(self.texts), {f"{panel}.txt" for panel in RECORDS if panel != "sharing"})
        self.assertEqual(len(self.notices), len(RECORDS))
        self.assertIn("::recorded, but its digest failed: TypeError", self.notices[3])


class Digest(unittest.TestCase):
    def test_it_lists_the_showing_nodes_a_gate_could_use(self):
        lines = probe.digest(reading(
            node("application", "org.gnome.Settings", states=()),
            node("frame", "Users", 1),
            node("panel", depth=2),
            node("panel", depth=3, id="users_page"),
            node("switch", depth=4, states=("showing", "sensitive", "checked", "focusable", "visible"),
                 actions=("toggle",)),
            node("button", depth=4),
            node("panel", depth=4, actions=("menu.popup",)),
            node("switch", "Hidden", 4, states=("sensitive",)),
            node("label", "Twice", 4), node("label", "Twice", 4), node("label", "Twice", 5), truncated=True))
        self.assertEqual(lines[0], "settled=true truncated=true nodes=11 listed=7")
        self.assertEqual(lines[2:], [
            '1 frame "Users" [showing]',
            '3 panel "" id="users_page" [showing]',
            '4 switch "" actions=toggle [showing sensitive focusable checked]',
            '4 button "" [showing]',
            '4 panel "" actions=menu.popup [showing]',
            '4 label "Twice" [showing]',
            '5 label "Twice" [showing]'])
        self.assertNotIn("secret", "\n".join(lines))

    def test_the_panel_comes_before_the_settings_sidebar(self):
        sidebar = ("Network", "Bluetooth", "Displays", "Sound", "Power", "Online Accounts", "Sharing")
        nodes = [node("frame", "Settings"), node("panel", depth=1), node("list", depth=2),
                 *(node("list item", name, 3) for name in sidebar), node("switch", "Wired", 2)]
        lines = probe.digest(reading(*nodes))
        self.assertEqual(lines[2:5], ['0 frame "Settings" [showing]', '2 switch "Wired" [showing]',
                                      "Settings sidebar:"])
        self.assertEqual(lines[5], '3 list item "Network" [showing]')
        # Rows that hang from the window itself cannot be told apart.
        flat = probe.digest(reading(node("frame", "Settings"), *(node("list item", name, 1) for name in sidebar),
                                    node("switch", "Wired", 1)))
        self.assertNotIn("Settings sidebar:", flat)
        self.assertEqual(flat[-1], '1 switch "Wired" [showing]')

    def test_a_service_is_owned_activatable_or_absent_and_no_other_name_is_told(self):
        names = {"session": {"owners": {"org.gnome.SettingsDaemon.Rfkill": {"pid": 4, "comm": "gsd-rfkill"},
                                        "org.example.Private": None},
                             "activatable": ["org.gnome.OnlineAccounts"]},
                 "system": {"owners": {"org.freedesktop.NetworkManager": None},
                            "activatable": ["org.freedesktop.NetworkManager"]}}
        line = probe.digest(reading(node("frame", "Network"), names=names))[1]
        self.assertEqual(line, "services: NetworkManager=owned BlueZ=absent OnlineAccounts=activatable "
                               "AccountsService=absent locale1=absent PackageKit=absent CUPS=absent "
                               "cups-pk-helper=absent gsd-sharing=absent gsd-rfkill=owned")

    def test_guest_text_cannot_start_a_workflow_command(self):
        hostile = "Wi-Fi\n::error::owned\r\n##[error]100%\x1b[31m\x85::warning::\u2028\ud800"
        session = Session()
        session.reading = lambda panel: reading(node("switch", hostile, id=hostile, actions=(hostile,)),
                                                node(hostile, "x"))
        with tempfile.TemporaryDirectory() as out, step_log(actions=True) as said:
            probe.run(session, session.connect, out)
        log = said.getvalue()
        for line in re.split(r"[\r\n\x85\u2028]", log.rstrip("\n")):
            self.assertRegex(line, r"^(settings-probe [a-z-]+: |::notice title=settings-probe [a-z-]+::)")
        self.assertNotIn("##[", log)
        self.assertNotRegex(log, "[\x00-\x09\x0b-\x1f\x7f-\x9f\u2028\ud800]")
        self.assertIn("100%25", log)

    def test_a_raw_error_is_escaped_as_the_runner_reads_it(self):
        self.assertEqual(probe.notice("a,b:c%", ["50%\r\n::error::x"], "a.txt"),
                         "::notice title=settings-probe a%2Cb%3Ac%25::50%25%0D%0A::error::x")

    def test_a_long_digest_is_cut_on_a_line_within_the_limit(self):
        lines = [f'{i} label "50% é" [showing]' for i in range(500)]
        command = probe.notice("users", lines, "users.txt")
        self.assertLess(len(command.encode()), 3500)
        *kept, marker = command.split("::", 2)[2].split("%0A")
        self.assertEqual(kept, [line.replace("%", "%25") for line in lines[:len(kept)]])
        self.assertEqual(marker, f"... {500 - len(kept)} more lines in users.txt")
        self.assertGreater(len(command.encode()), 3400)
        self.assertNotIn("more lines", probe.notice("users", lines[:20], "users.txt"))

    def test_one_endless_name_or_error_does_not_empty_the_notice(self):
        line = probe.digest(reading(node("label", "%" * 9000)))[2]
        self.assertIn("…", line)
        self.assertIn("%25", probe.notice("users", [line], "users.txt"))
        with step_log(actions=True) as said:
            probe.report_unrecorded("users", "\U0001f4a5" * 9000)
        self.assertIn("not recorded: \U0001f4a5", said.getvalue().splitlines()[-1])
        self.assertLess(len(said.getvalue().splitlines()[-1].encode()), 3500)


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
    def test_only_a_showing_node_has_window_relative_extents(self):
        shown, hidden = Node("button", "Formats", states=("showing",)), Node("button", "Hidden")
        shown.get_extents = lambda coords: types.SimpleNamespace(x=1, y=2, width=3, height=4) \
            if coords == "window" else None
        nodes, _ = guest.walk(Node("list", children=[shown, hidden]), ValueError, coords="window")
        self.assertEqual([n.get("extents") for n in nodes], [None, [1, 2, 3, 4], None])

    def test_the_window_is_the_focused_settings_window_in_the_compositors_state(self):
        state = {"focused": 2, "windows": [{"id": 1, "app_id": "other", "rect": [0, 0, 1, 1]},
                                           {"id": 2, "app_id": "org.gnome.Settings", "rect": WINDOW}]}
        with mock.patch.object(guest, "owner", return_value=types.SimpleNamespace(pw_uid=1000)), \
                mock.patch.object(guest.pathlib.Path, "read_text", autospec=True,
                                  side_effect=lambda path: self.assertEqual(
                                      str(path), "/run/user/1000/tuna-vm-state.json") or json.dumps(state)):
            self.assertEqual(guest.settings_window(), {"rect": WINDOW})
            state["focused"] = 1
            with self.assertRaisesRegex(RuntimeError, "focus"):
                guest.settings_window()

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
        with tempfile.TemporaryDirectory() as out, step_log(), \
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

    def test_the_lanes_own_failure_line_cannot_start_a_workflow_command(self):
        lane = load("tuna_vm_lane_settings", LANE)
        with tempfile.TemporaryDirectory() as out, step_log(), \
                mock.patch.object(lane, "boot", return_value=(mock.Mock(), "qmp", "serial", True, "qga")), \
                mock.patch.object(lane.baseline, "Qmp"), \
                mock.patch.object(lane, "gdm_login", side_effect=RuntimeError("gone\n::error::x\r##[error]y")):
            args = types.SimpleNamespace(out=out, disk="disk.raw", timeout=5, require_kvm=True, meta=[])
            with self.assertRaises(SystemExit) as stopped:
                lane.settings_probe_lane(args)
        self.assertEqual(str(stopped.exception), "tuna-vm-lane: settings probe incomplete: "
                                                 "RuntimeError: gone ::error::x ## [error]y")

    def test_the_lane_notices_every_panel_of_a_boot_that_failed(self):
        lane = load("tuna_vm_lane_settings", LANE)
        with tempfile.TemporaryDirectory() as out, step_log(actions=True) as said, \
                mock.patch.object(lane, "boot", return_value=(mock.Mock(), "qmp", "serial", True, "qga")), \
                mock.patch.object(lane.baseline, "Qmp"), \
                mock.patch.object(lane, "gdm_login", side_effect=RuntimeError("no greeter")):
            args = types.SimpleNamespace(out=out, disk="disk.raw", timeout=5, require_kvm=True, meta=[])
            with self.assertRaises(SystemExit):
                lane.settings_probe_lane(args)
        self.assertEqual([line for line in said.getvalue().splitlines() if line.startswith("::")],
                         [f"::notice title=settings-probe {panel}::not recorded: RuntimeError: no greeter"
                          for panel in probe.PANELS])


if __name__ == "__main__":
    unittest.main()
