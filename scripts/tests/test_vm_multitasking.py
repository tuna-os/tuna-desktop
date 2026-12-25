"""V-WORKSPACES-PERSIST's verdict and the Settings page's focus reading; no VM."""
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import vm_multitasking as gate  # noqa: E402

DEFAULTS = {"num-workspaces": "4", "dynamic-workspaces": "true", "workspaces-only-on-primary": "true"}


class Agent:
    """A session whose compositor applies the stored keys. `fault` names what
    the restart (or the restore) breaks."""
    def __init__(self, fault=None, **values):
        self.fault, self.values, self.boot, self.applied = fault, {**DEFAULTS, **values}, 1, True
        self.unready = 0

    def restart(self):
        self.boot += self.fault != "no restart"
        if self.fault == "keys lost":
            self.values = dict(DEFAULTS)
        self.applied = self.fault != "keys not applied"
        self.unready = {"slow login": 5, "no state": 10 ** 6}.get(self.fault, 0)

    def run(self, action, *args, timeout=30):
        assert action == "wm-multitasking", action
        if args[0] == "set":
            if self.fault == "count not restorable" and args[1:] == ("num-workspaces", DEFAULTS["num-workspaces"]):
                return {"gates_error": "ValueError: invalid"}
            if self.fault == "set refused":
                return {"gates_error": "ValueError: invalid"}
            self.values[args[1]] = args[2]
            return {}
        if self.unready:
            self.unready -= 1
            return {"gates_error": "FileNotFoundError: tuna-vm-state.json"}
        values = self.values if self.applied else DEFAULTS
        dynamic, count = values["dynamic-workspaces"] == "true", int(values["num-workspaces"])
        return {"boot_id": f"boot-{self.boot}", "scene": {
            "workspaces": list(range(2 if dynamic else count)),
            "multitasking": {"num_workspaces": count, "dynamic_workspaces": dynamic,
                             "workspaces_only_on_primary": values["workspaces-only-on-primary"] == "true"}}}


class AppsEdges(unittest.TestCase):
    def test_switcher_items_are_the_named_list_items(self):
        nodes = [{"role": "list item", "name": "Settings"}, {"role": "list item", "name": ""},
                 {"role": "label", "name": "Settings"}]
        self.assertEqual(gate.switcher_items(nodes), ["Settings"])

    def test_the_switcher_lists_the_other_workspace_only_when_included(self):
        self.assertEqual(gate.switcher_problems(["Settings"], True), [])
        self.assertEqual(gate.switcher_problems(["Settings", "Other"], False), [])
        for items, current in ((["Settings", "Other"], True), (["Settings"], False), (["Other"], True),
                               (["Other", "Another"], False), ([], True)):
            with self.subTest(items=items, current=current):
                self.assertTrue(gate.switcher_problems(items, current))

    def test_a_drop_on_the_left_edge_tiles_or_floats(self):
        before = [320, 190, 640, 420]
        self.assertEqual(gate.edge_drop_problems(before, [0, 32, 640, 768], True, 1280), [])
        self.assertEqual(gate.edge_drop_problems(before, [-319, 390, 640, 420], False, 1280), [])
        self.assertTrue(gate.edge_drop_problems(before, [-319, 390, 640, 420], True, 1280))
        self.assertTrue(gate.edge_drop_problems(before, [0, 32, 640, 768], False, 1280))
        self.assertTrue(gate.edge_drop_problems(before, before, False, 1280))


class Persist(unittest.TestCase):
    def drive(self, fault=None, reached=True, **values):
        agent, records, now = Agent(fault, **values), [], [0.0]
        with tempfile.TemporaryDirectory() as out, mock.patch.object(gate, "time") as clock:
            clock.monotonic.side_effect = lambda: now[0]
            clock.sleep.side_effect = lambda seconds: now.__setitem__(0, now[0] + seconds)
            persist = gate.MultitaskingPersist(out, lambda *row: records.append(row))
            persist.before(agent)
            if reached:
                agent.restart()
                persist.after(agent)
            persist.finish()
            evidence = json.loads(Path(out, "workspaces-persist.json").read_text())
        (name, passed, detail), = records  # one verdict
        self.assertEqual(name, "V-WORKSPACES-PERSIST")
        return agent, passed, detail, evidence

    def test_values_unlike_the_sessions_own_survive_and_are_restored(self):
        for values in ({}, {"num-workspaces": "3", "dynamic-workspaces": "false", "workspaces-only-on-primary": "false"}):
            with self.subTest(values):
                agent, passed, detail, evidence = self.drive(**values)
                self.assertTrue(passed, detail)
                self.assertIn("boot-1 -> boot-2", detail)
                self.assertEqual(agent.values, {**DEFAULTS, **values})
                target = evidence["target"]
                self.assertEqual(target["dynamic-workspaces"], "false")
                for key in ("num-workspaces", "workspaces-only-on-primary"):
                    self.assertNotEqual(target[key], agent.values[key])

    def test_a_state_file_late_after_the_login_is_waited_for(self):
        self.assertTrue(self.drive("slow login")[1])

    def test_each_loss_fails(self):
        for fault, message in (("no restart", "the boot ID did not change"), ("keys lost", "after the restart"),
                               ("keys not applied", "after the restart"), ("set refused", "ValueError: invalid"),
                               ("no state", "FileNotFoundError")):
            with self.subTest(fault):
                _, passed, detail, _ = self.drive(fault)
                self.assertFalse(passed)
                self.assertIn(message, detail)

    def test_one_refused_setting_does_not_stop_the_others_being_restored(self):
        agent, passed, detail, _ = self.drive("count not restorable")
        self.assertFalse(passed)
        self.assertIn("ValueError: invalid", detail)
        self.assertEqual(agent.values, {**DEFAULTS, "num-workspaces": "3"})

    def test_a_restart_never_reached_is_no_pass(self):
        _, passed, detail, _ = self.drive(reached=False)
        self.assertFalse(passed)
        self.assertIn("never observed", detail)


class PageFocus(unittest.TestCase):
    def nodes(self, focused):
        rows = [(1, "frame", "Settings"), (2, "list", ""), (3, "list item", "Displays"), (2, "list", ""),
                (3, "list item", "_Dynamic Workspaces"), (4, "check box", "Dynamic Workspaces"),
                (3, "list item", ""), (4, "label", "_Number of Workspaces"), (4, "spin button", "")]
        return [{"depth": d, "role": r, "name": n, "focused": i == focused} for i, (d, r, n) in enumerate(rows)]

    def test_the_row_is_the_nearest_one_whatever_carries_its_title(self):
        for focused, expected in ((4, ("Dynamic Workspaces", "list item")), (5, ("Dynamic Workspaces", "check box")),
                                  (6, ("Number of Workspaces", "list item")), (8, ("Number of Workspaces", "spin button")),
                                  (2, (None, "list item")), (None, (None, None))):
            with self.subTest(focused=focused):
                self.assertEqual(gate.page_focus(self.nodes(focused)), expected)


if __name__ == "__main__":
    unittest.main()
