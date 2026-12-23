"""Harness logic of the installed search gates (scripts/lib/vm_search_gates.py):
J-SEARCH-COMPOSE-SOURCES, -CAPS, -DEDUP, -SLOW, -ACTIVATE, -CANCEL and -FAIL.

The gates run end to end against a fake session that follows the overview's
documented rules (docs/design/search-result-composition.md) and answers from
the guest probe's own SEARCH_PLAN, once whole and once per broken rule each
gate must catch. No guest or GTK qualification: the marlin-vm lane proves them.
"""
import ast
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_search_gates as search  # noqa: E402

GUEST = (ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates").read_text()


def guest_constants(*names):
    scope = {}
    for node in ast.parse(GUEST).body:
        if isinstance(node, ast.Assign) and getattr(node.targets[0], "id", None) in names:
            exec(compile(ast.Module(body=[node], type_ignores=[]), "guest", "exec"), scope)
    return [scope[name] for name in names]


ROLES, APPS, PLAN = guest_constants("SEARCH_ROLES", "SEARCH_APPS", "SEARCH_PLAN")
ERROR = "Error: GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: The name is not activatable"


class World:
    """The overview's search and the providers, on a clock of their own."""

    def __init__(self, quirks=()):
        self.quirks, self.now = set(quirks), 1000.0
        self.overview, self.query, self.dropped, self.stopped = False, "", False, False
        self.log, self.pending, self.shown, self.default = [], [], {}, None
        self.order = ["zlate", *(r for r in ROLES if r != "zlate")]
        if "shadow-searched" in self.quirks:
            self.order.append("shadow")

    def sleep(self, seconds):
        self.now += seconds

    def monotonic(self):
        self.now += 0.01
        return self.now

    def write(self, event, role, t=None, **row):
        self.log.append({"event": event, "role": role, **row, "t": self.now if t is None else t})

    def type(self, query):
        self.query, self.shown, self.default = query, {}, None
        for ask in self.pending:
            ask["cancelled"] = "late-answer-shows" not in self.quirks
        if query not in PLAN:
            return
        for role in self.order:
            if role == "dead" and self.dropped or role == "tail" and "tail-not-loaded" in self.quirks:
                continue
            self.write("asked", role, query=query)
            count, delay = PLAN[query].get(role, (0, 0))
            self.pending.append({"role": role, "query": query, "count": count, "asked": self.now,
                                 "due": self.now + delay, "cancelled": False})

    def settle(self):
        """Deliver the answers due by now, in the order they come."""
        for ask in sorted(self.pending, key=lambda a: a["due"]):
            if ask["due"] > self.now:
                continue
            self.pending.remove(ask)
            role, query, count = ask["role"], ask["query"], ask["count"]
            self.write("answered", role, ask["due"], query=query, count=count)
            late = ask["due"] - ask["asked"] > search.CALL_TIMEOUT_S and "no-timeout" not in self.quirks
            if count and not ask["cancelled"] and not late:
                cap = 5 if "no-cap" in self.quirks else search.PROVIDER_ROWS
                self.shown[f"{role} {query}"] = [f"{role.title()} {query} {n}" for n in range(1, min(count, cap) + 1)]
                self.default = self.default or (role, f"{query}:1")

    def buttons(self):
        self.settle()
        blocked = ("providers-block" in self.quirks and any(a["query"] == self.query and a["due"] - a["asked"] > 5
                                                            and self.now < a["asked"] + 5.5 for a in self.pending))
        if not self.query or blocked:
            return []
        rows, y = [], 100
        tiles = [name for name in APPS.values() if self.query in name.lower()][:search.APP_TILES]
        if "tile-collapsed" in self.quirks and self.query == "vmdedup":
            tiles = []
        rows += [(name, [100 + 150 * i, y, 145, 145]) for i, name in enumerate(tiles)]
        y += 160
        sections = list(self.shown) if "arrival-order" in self.quirks else sorted(
            self.shown, key=lambda key: self.order.index(key.split()[0]))
        for key in sections:
            role = key.split()[0]
            rows.append((APPS.get(role, "Vmdedup Burst"), [100, y, 60, 60]))
            for name in self.shown[key]:
                rows.append((name, [200, y, 400, 40]))
                y += 44
            y += 12
        return rows

    def nodes(self):
        nodes = [{"role": "text box", "name": "Search", "toplevel": "Search", "extents": [0, 0, 400, 40]}]
        for name, rect in self.buttons():
            x, y, w, h = rect
            # GTK's double exposure, and the label inside.
            nodes += [{"role": "button", "name": name, "toplevel": "Search", "extents": rect},
                      {"role": "push button", "name": name, "toplevel": "Search", "extents": [x + 1, y + 1, w - 2, h - 2]},
                      {"role": "label", "name": name, "toplevel": "Search", "extents": [x + 5, y + 5, 20, 10]}]
        return nodes

    def scene(self):
        return {"overview_open": self.overview, "overview_progress": 1.0 if self.overview else 0.0,
                "overview_search": bool(self.query), "session_mode": "gnome",
                "layers": [{"namespace": "tuna-shell-overview", "rect": [0, 32, 1280, 700]}]}

    def close(self):
        self.type("")
        self.overview = False

    def deliver(self, event, role, args):
        self.write(event, "tail" if "wrong-provider" in self.quirks else role, args=args)
        self.close()

    def press(self, point):
        for name, (x, y, w, h) in self.buttons():
            if not (x <= point[0] < x + w and y <= point[1] - 32 < y + h):
                continue
            source, _, rest = name.partition(" ")
            if source.lower() in ROLES and " " in rest:
                self.deliver("activated", source.lower(), [rest.replace(" ", ":"), [self.query]])
            else:
                role = next(r for r in ROLES if APPS[r] == name)
                self.deliver("launched", role, [[self.query]])
            return

    # -- the lane's input and the guest probe --------------------------------
    def keys(self, *names, hold_ms=80):
        self.now += 0.2
        self.settle()
        if names == ("meta_l",):
            self.overview = True
        elif names == ("esc",):
            if self.query and "escape-closes" not in self.quirks:
                self.type("")
            else:
                self.close()
        elif names == ("ret",):
            role, ident = self.default
            self.deliver("activated", role, [ident, [self.query]])
        elif names == ("backspace",):
            self.type(self.query[:-1])
        else:
            self.type(self.query + names[0])

    def type_text(self, text):
        for char in text:
            self.keys(char)

    def click(self, x, y):
        self.settle()
        self.press((x, y))

    def frame(self, path):
        Path(path).write_bytes(b"")

    def cmd(self, name, **args):
        assert name == "screendump", name
        Path(args["filename"]).write_bytes(b"")

    def run(self, action, *args, timeout=30):
        self.now += 0.2
        self.settle()
        if action == "gates-state":
            return {"fixtures": {}, "scene": self.scene()}
        if action == "gates-a11y":
            nodes = self.nodes()
            return {"nodes": nodes, "visited": 10, "scene": self.scene(), "time": self.now}
        if action == "gates-stop":
            self.stopped = True
            return {"confirmed": "cleanup-unconfirmed" not in self.quirks}
        assert action == "gates-search", action
        if args[0] == "start":
            return {"gates_error": "RuntimeError: no bus"} if "no-start" in self.quirks else {"disabled": []}
        if args[0] == "drop":
            self.dropped = True
            return {"bus_name": "dead", "error": "timed out" if "other-error" in self.quirks else ERROR}
        assert args[0] == "read", args
        return {"events": list(self.log), "now": self.now}


def run_world(*quirks):
    world, records = World(quirks), {}
    with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", world.sleep), \
            mock.patch("time.monotonic", world.monotonic):
        try:
            search.run(world, world, out, lambda name, ok, detail: records.__setitem__(name, (ok, detail)),
                       lambda _path: None)
        finally:
            world.files = sorted(path.name for path in Path(out, "search-gates").iterdir())
            world.records = records
            steps = Path(out, "search-gates", "steps.json")
            world.steps = json.loads(steps.read_text()) if steps.exists() else None
    return world


class EndToEnd(unittest.TestCase):
    def test_every_gate_passes_on_an_overview_that_behaves(self):
        world = run_world()
        self.assertEqual({n: d for n, (ok, d) in world.records.items() if not ok}, {})
        self.assertEqual(tuple(world.records), search.GATES)
        self.assertTrue(world.stopped)
        self.assertFalse(world.overview)
        self.assertLessEqual({"composed.json", "dedup.json", "slow.json", "activate.json", "cancel.json", "fail.json"},
                             set(world.files))

    def test_each_gate_catches_its_own_breakage(self):
        cases = {"arrival-order": ("SOURCES", "is not below"),
                 "no-cap": ("CAPS", "not its first 3"),
                 "tile-collapsed": ("DEDUP", "shows 1 times"),
                 "shadow-searched": ("DEDUP", "same desktop id was searched"),
                 "no-timeout": ("SLOW", "after its timeout got a section"),
                 "providers-block": ("SLOW", "not within 5 s"),
                 "escape-closes": ("SLOW", "did not clear the search"),
                 "wrong-provider": ("ACTIVATE", "row: the providers received"),
                 "late-answer-shows": ("CANCEL", "late answer showed"),
                 "other-error": ("FAIL", "not an activation failure")}
        for quirk, (gate, message) in cases.items():
            with self.subTest(quirk):
                records = run_world(quirk).records
                ok, detail = records[f"J-SEARCH-COMPOSE-{gate}"]
                self.assertFalse(ok, detail)
                self.assertIn(message, detail)
                self.assertEqual([n for n, (ok, _) in records.items() if not ok], [f"J-SEARCH-COMPOSE-{gate}"])

    def test_providers_that_never_load_fail_every_gate_by_name(self):
        for quirk, message in (("tail-not-loaded", "of the providers"), ("no-start", "no bus")):
            with self.subTest(quirk):
                world = run_world(quirk)
                self.assertEqual(set(world.records), set(search.GATES))
                self.assertTrue(all(not ok and message in detail for ok, detail in world.records.values()))
                self.assertTrue(world.stopped)

    def test_unconfirmed_cleanup_raises(self):
        with self.assertRaisesRegex(RuntimeError, "not retired"):
            run_world("cleanup-unconfirmed")


class Observations(unittest.TestCase):
    def test_nested_exposure_is_one_button_and_separate_ones_stay_two(self):
        def node(rect, role="button"):
            return {"role": role, "name": "A", "toplevel": "Search", "extents": rect}
        self.assertEqual(search.buttons([node([0, 0, 50, 50]), node([2, 2, 40, 40], "push button"),
                                         node([5, 5, 9, 9], "label")]), [("A", (2, 2, 40, 40))])
        self.assertEqual(len(search.buttons([node([0, 0, 50, 50]), node([0, 90, 50, 50])])), 2)

    def test_a_race_needs_the_old_answer_after_the_new_question(self):
        def event(name, query, t):
            return {"event": name, "role": "zlate", "query": query, "t": t}
        self.assertTrue(search.raced([event("asked", "b", 1), event("answered", "a", 2)], "a", "b", "zlate"))
        self.assertFalse(search.raced([event("answered", "a", 1), event("asked", "b", 2)], "a", "b", "zlate"))
        self.assertFalse(search.raced([event("asked", "b", 1)], "a", "b", "zlate"))


class Fixture(unittest.TestCase):
    def test_the_plan_can_prove_the_rules(self):
        # Unlisted providers sort by desktop id, so by role; zlate is last without sort-order.
        self.assertEqual(sorted(ROLES), list(ROLES))
        self.assertEqual(set(ROLES), search.LOADED)
        self.assertEqual({r.title(): APPS[r] for r in ("burst", "tail", "zlate")}, search.ICONS)
        self.assertGreater(PLAN["vmstuck"]["stuck"][1], search.CALL_TIMEOUT_S)
        self.assertLess(PLAN["vmlate"]["zlate"][1], search.CALL_TIMEOUT_S)
        self.assertGreater(sum("vmcompose" in name.lower() for name in APPS.values()), search.APP_TILES)

    def test_the_limits_are_the_shells(self):
        providers = (ROOT / "crates/shell-gtk/src/providers.rs").read_text()
        self.assertIn(f"MAX_ROWS: usize = {search.PROVIDER_ROWS};", providers)
        self.assertIn(f"CALL_TIMEOUT_MS: i32 = {search.CALL_TIMEOUT_S * 1000};", providers)
        self.assertIn(f"MAX_RESULTS: usize = {search.APP_TILES};",
                      (ROOT / "crates/shell-gtk/src/overview.rs").read_text())

    def test_the_lane_runs_the_gates_and_defaults_each(self):
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        self.assertTrue('on_tablet("search-gates"' in lane)
        self.assertTrue("for gate in SEARCH_GATES:" in lane)

    def test_the_ledger_cites_every_gate(self):
        row = (ROOT / "docs/parity/P-OV-04.md").read_text()
        for gate in search.GATES:
            self.assertTrue(f"- journey:{gate}\n" in row, gate)


if __name__ == "__main__":
    unittest.main()
