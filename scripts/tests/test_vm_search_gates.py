"""Harness logic of the installed search gates (scripts/lib/vm_search_gates.py):
J-SEARCH-COMPOSE-SOURCES, -CAPS, -DEDUP, -SLOW, -ACTIVATE, -CANCEL and -FAIL,
V-SEARCH-DISABLE-EXTERNAL, V-ICON-THEME and V-SEARCH-ENABLED.

The gates run end to end against a fake session that follows the overview's
documented rules (docs/design/search-result-composition.md) and answers from
the guest probe's own SEARCH_PLAN, once whole and once per broken rule each
gate must catch. The guest probe's own settings and files are tested against a
fake gsettings and a temporary home. No guest or GTK qualification: the
marlin-vm lane proves them.
"""
import ast
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import types
import unittest
from importlib.machinery import SourceFileLoader
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_search_gates as search  # noqa: E402
from vm_desktop_gates import HEIGHT, WIDTH  # noqa: E402

GUEST_PATH = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-desktop-gates"
GUEST = GUEST_PATH.read_text()
THEME = "fixture-theme"
OPT_IN = "['fixture-optin.desktop']"
MAGENTA = bytes((255, 0, 255))


def load_guest():
    """The guest probe as a module; it looks its session owner up on import."""
    loader = SourceFileLoader("tuna_vm_desktop_gates_search", str(GUEST_PATH))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    owner = types.SimpleNamespace(pw_name="tuna-test", pw_uid=os.getuid(), pw_gid=os.getgid(), pw_dir="/nonexistent")
    with mock.patch("pwd.getpwnam", return_value=owner):
        loader.exec_module(module)
    return module


def painted(rects, size=(WIDTH, HEIGHT)):
    """A black frame with solid magenta `rects`."""
    width, height = size
    data = bytearray(width * height * 3)
    for x, y, w, h in rects:
        for row in range(y, y + h):
            data[(row * width + x) * 3:(row * width + x + w) * 3] = MAGENTA * w
    return width, height, bytes(data)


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
        self.external_off, self.theme, self.restored, self.opted_in = False, None, [], False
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
        if self.external_off:
            if "asked-while-disabled" in self.quirks:
                self.write("asked", "burst", query=query)
            return
        for role in self.order:
            if role == "dead" and self.dropped or role == "tail" and "tail-not-loaded" in self.quirks:
                continue
            if role == "tail" and query == "vmoptin" and "control-missing" in self.quirks:
                continue
            if role == "optin" and not self.opted_in and "on-before-opt-in" not in self.quirks and not (
                    "asked-once-early" in self.quirks and query == "vmready"):
                if "asked-after-restore" in self.quirks and "enabled" in self.restored:
                    self.write("asked", role, query=query)
                continue
            if role != "optin" or "rows-unasked" not in self.quirks:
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
        if "tile-needs-provider" in self.quirks and self.external_off:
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
        assert name in ("screendump", "input-send-event"), name
        if name == "screendump":
            Path(args["filename"]).write_bytes(b"")

    def read_ppm(self, _path):
        """The framebuffer: black, but for the fixture theme's icon in its tile."""
        themed = self.theme == THEME and "icon-stays-default" not in self.quirks
        shown = themed or "magenta-at-baseline" in self.quirks
        tiles = [rect for name, rect in self.buttons() if name == "Vmicon Tile"]
        side = 20 if "small-icon" in self.quirks else 96
        return painted([(x + 24, y + 32 + 10, side, side) for x, y, _, _ in tiles] if shown else [])

    def setting(self, action, name, value=None):
        if action == "restore" and f"{name}-restore-fails" in self.quirks:
            return {"gates_error": "RuntimeError: the key was not restored"}
        if action == "restore":
            self.restored.append(name)
        if name == "disable-external":
            assert value == ("true" if action == "set" else None), value
            if action == "set":
                self.external_off = "disable-ignored" not in self.quirks
            else:
                self.external_off = self.external_off and "provider-never-returns" in self.quirks
        elif name == "enabled":
            assert value == (OPT_IN if action == "set" else None), value
            if action == "set":
                self.opted_in = "opt-in-ignored" not in self.quirks
            else:
                self.opted_in = self.opted_in and "stays-opted-in" in self.quirks
        else:
            assert (name, value) == ("icon-theme", THEME if action == "set" else None), (name, value)
            if action == "set":
                self.theme = THEME
            elif "icon-stays-fixture" not in self.quirks:
                self.theme = None
            if action == "restore" and "search-closes" in self.quirks:
                self.close()
        return {name: "read"}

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
            return {"gates_error": "RuntimeError: no bus"} if "no-start" in self.quirks else {
                "disabled": [], "icon_theme": THEME, "enabled": OPT_IN}
        if args[0] in ("set", "restore"):
            return self.setting(args[0], *args[2:])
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
                       world.read_ppm)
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
        self.assertLessEqual({"composed.json", "dedup.json", "slow.json", "activate.json", "cancel.json", "fail.json",
                              "disable-external.json", "icon-theme.json", "enabled.json", "enabled.png"},
                             set(world.files))
        self.assertFalse(world.opted_in)
        self.assertFalse(world.external_off)
        self.assertIsNone(world.theme)

    def test_the_settings_gates_run_before_a_provider_is_killed(self):
        self.assertEqual(search.GATES[-4:], ("V-SEARCH-DISABLE-EXTERNAL", "V-ICON-THEME", "V-SEARCH-ENABLED",
                                             "J-SEARCH-COMPOSE-FAIL"))

    def test_the_settings_gates_catch_their_own_breakage(self):
        external, icon, enabled = "V-SEARCH-DISABLE-EXTERNAL", "V-ICON-THEME", "V-SEARCH-ENABLED"
        keys = {external: "disable-external", icon: "icon-theme", enabled: "enabled"}
        cases = {"disable-ignored": (external, "still show"),
                 "asked-while-disabled": (external, "were still asked"),
                 "tile-needs-provider": (external, "tile never showed"),
                 "provider-never-returns": (external, "after the key was restored"),
                 "disable-external-restore-fails": (external, "was not restored"),
                 "magenta-at-baseline": (icon, "before icon-theme changed"),
                 "icon-stays-default": (icon, "did not take the fixture theme's icon"),
                 "small-icon": (icon, "did not take the fixture theme's icon"),
                 "icon-stays-fixture": (icon, "kept the fixture theme's icon"),
                 "search-closes": (icon, "the tile"),
                 "icon-theme-restore-fails": (icon, "was not restored"),
                 "on-before-opt-in": (enabled, "before the key changed: the app shows 2 times"),
                 "asked-once-early": (enabled, "asked before it was opted in"),
                 "opt-in-ignored": (enabled, "with the provider in enabled: the opt-in provider shows []"),
                 "rows-unasked": (enabled, "was never asked"),
                 "control-missing": (enabled, "the control provider shows []"),
                 "stays-opted-in": (enabled, "after the key was restored: the app shows 2 times"),
                 "asked-after-restore": (enabled, "after the key was restored: the opt-in provider was still asked"),
                 "enabled-restore-fails": (enabled, "was not restored")}
        for quirk, (gate, message) in cases.items():
            with self.subTest(quirk):
                world = run_world(quirk)
                ok, detail = world.records[gate]
                self.assertFalse(ok, detail)
                self.assertIn(message, detail)
                # Providers that stay off leave the later gates nothing to search.
                also = {enabled, "J-SEARCH-COMPOSE-FAIL"} if quirk in (
                    "provider-never-returns", "disable-external-restore-fails") else set()
                self.assertEqual({n for n, (ok, _) in world.records.items() if not ok}, {gate} | also)
                if "restore-fails" not in quirk:
                    self.assertIn(keys[gate], world.restored)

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
                # V-SEARCH-DISABLE-EXTERNAL judges by the same app's tile.
                also = ["V-SEARCH-DISABLE-EXTERNAL"] if quirk == "tile-collapsed" else []
                self.assertEqual([n for n, (ok, _) in records.items() if not ok],
                                 [f"J-SEARCH-COMPOSE-{gate}", *also])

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


    def test_magenta_is_measured_inside_the_tile_only(self):
        image = painted([(10, 10, 96, 96), (300, 10, 40, 40)])
        self.assertEqual(search.magenta(image, [0, 0, 145, 145]), (96, 96 * 96))
        self.assertEqual(search.magenta(image, [150, 0, 100, 145]), (0, 0))
        self.assertEqual(search.magenta(image, [50, 0, 100, 145]), (56, 56 * 96))
        with self.assertRaises(search.GateError):
            search.magenta(painted([], (640, 480)), [0, 0, 145, 145])

    def test_providers_are_off_only_with_the_tile_alone_and_nobody_asked(self):
        tile, row = ("Vmdedup Burst", [0, 0, 9, 9]), ("Burst vmdedup 1", [0, 20, 9, 9])
        asked = {"event": "asked", "role": "tail", "query": "vmdedup", "t": 1}
        self.assertEqual(search.external_off_problems([tile], [], "vmdedup"), [])
        for shown, events in (([], []), ([tile, tile], []), ([tile, row], []), ([tile], [asked])):
            self.assertEqual(len(search.external_off_problems(shown, events, "vmdedup")), 1, (shown, events))

    def test_an_opt_in_provider_is_judged_by_its_rows_its_log_and_the_control(self):
        def row(name):
            return name, [0, 0, 9, 9]
        tile, control = row("Vmoptin Optin"), row("Tail vmoptin 1")
        both = [row("Optin vmoptin 1"), row("Optin vmoptin 2")]
        asked = {"event": "asked", "role": "optin", "query": "vmoptin", "t": 1}
        other = {**asked, "query": "vmready"}
        off, on = search.enabled_off_problems, search.enabled_on_problems
        self.assertEqual(off([tile, control], [], "vmoptin"), [])
        for shown, events in (([control], []), ([tile, tile, control], []), ([tile, control, *both], []),
                              ([tile, control], [asked]), ([tile], [])):
            self.assertEqual(len(off(shown, events, "vmoptin")), 1, (shown, events))
        self.assertEqual(on([tile, tile, control, *both], [asked], "vmoptin"), [])
        for shown, events in (([tile, control], [asked]), ([tile, control, both[0]], [asked]),
                              ([tile, control, *both], []), ([tile, control, *both], [other]),
                              ([tile, *both], [asked])):
            self.assertEqual(len(on(shown, events, "vmoptin")), 1, (shown, events))


class GuestSettings(unittest.TestCase):
    """gates-search's three user keys and its icon theme, on a fake gsettings."""
    KEY = "0123456789abcdef"

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        self.guest = guest = load_guest()
        share = self.home / ".local" / "share"
        share.mkdir(parents=True)
        guest.RUNTIME, guest.SEARCH_SAVED = self.home, self.home / "saved.json"
        guest.APPS_DIR, guest.ICONS_DIR = share / "applications", share / "icons"
        guest.SEARCH_DIR, guest.SEARCH_SYSTEM_DATA = share / "gnome-shell" / "search-providers", ()
        self.theme = guest.search_theme(self.KEY)
        self.opt_in = f"['tuna-vm-gates-{self.KEY}-search-optin.desktop']"
        self.defaults = {"disable-external": "false", "icon-theme": "'Adwaita'", "disabled": "@as []",
                         "enabled": "@as []", "sort-order": "@as []"}
        self.user, self.refuse = {}, set()
        guest.call_user = self.call_user
        guest.spawn_user = lambda *_args, **_kw: guest.search_log(self.KEY).touch()
        guest.private_lines = lambda _path: ['{"event": "ready"}']
        guest.user_pids = lambda _key: []

    def call_user(self, *command, timeout=15):
        if command[-1] == "--search-user-keys":
            return json.dumps(sorted(set(self.user) & set(self.guest.SEARCH_KEYS)))
        _program, verb, schema, key, *value = command
        self.assertEqual(schema, "org.gnome.desktop.interface" if key == "icon-theme" else
                         "org.gnome.desktop.search-providers")
        if verb == "get":
            return self.user.get(key, self.defaults[key])
        if key in self.refuse:
            raise subprocess.CalledProcessError(1, command)
        if verb == "reset":
            self.user.pop(key, None)
        else:
            self.user[key] = value[0]
        return ""

    def call(self, action, *args):
        return self.guest.search(action, self.KEY, *args)

    def files(self):
        return sorted(str(path.relative_to(self.home)) for path in self.home.rglob("*") if path.is_file())

    def test_the_theme_is_the_proofs_and_belongs_to_the_user(self):
        self.assertEqual(self.call("start")["icon_theme"], self.theme)
        theme = self.guest.ICONS_DIR / self.theme
        index = (theme / "index.theme").read_text()
        self.assertIn("Directories=scalable/apps\n", index)
        self.assertIn('fill="#ff00ff"', (theme / "scalable/apps/applications-system.svg").read_text())
        entries = {path.read_text() for path in self.guest.APPS_DIR.iterdir()}
        self.assertEqual([("Name=Vmicon Tile" in text) for text in entries if "Icon=applications-system\n" in text],
                         [True])

    def test_only_the_opt_in_provider_is_off_by_default(self):
        self.assertEqual(self.call("start")["enabled"], self.opt_in)
        files = {path.name: path.read_text() for path in self.guest.SEARCH_DIR.iterdir()}
        self.assertEqual(len(files), len(ROLES) + 1)
        prefix = f"tuna-vm-gates-{self.KEY}-search"
        self.assertEqual([name for name, text in files.items() if "DefaultDisabled" in text], [f"{prefix}-optin.ini"])
        self.assertIn("\nDefaultDisabled=true\n", files[f"{prefix}-optin.ini"])
        self.assertIn(f"\nDesktopId={prefix}-optin.desktop\n", files[f"{prefix}-optin.ini"])
        self.assertIn("\nName=Vmoptin Optin\n", (self.guest.APPS_DIR / f"{prefix}-optin.desktop").read_text())
        self.assertNotIn("enabled", self.user)

    def test_restore_puts_back_the_users_value_or_resets(self):
        for before in ({}, {"icon-theme": "'Papirus'", "disable-external": "false",
                            "enabled": "['org.example.Mine.desktop']"}):
            with self.subTest(before):
                self.user = dict(before)
                self.call("start")
                self.assertEqual(self.call("set", "disable-external", "true"), {"disable-external": "true"})
                self.assertEqual(self.call("set", "icon-theme", self.theme), {"icon-theme": repr(self.theme)})
                self.assertEqual(self.call("set", "enabled", self.opt_in), {"enabled": self.opt_in})
                for name in ("disable-external", "icon-theme", "enabled"):
                    self.call("restore", name)
                    self.call("restore", name)
                self.assertEqual({k: v for k, v in self.user.items() if k in self.guest.SEARCH_KEYS}, before)
                self.call("stop")

    def test_other_keys_and_values_are_refused_before_any_write(self):
        with self.assertRaises(ValueError):
            self.call("set", "disable-external", "true")  # nothing kept to restore yet
        self.call("start")
        before = dict(self.user)
        for args in (("set", "icon-theme", "HighContrast"), ("set", "icon-theme"), ("set", "disable-external", "false"),
                     ("set", "enabled", "true"), ("set", "enabled"), ("set", "enabled", "[]"),
                     ("set", "enabled", "['org.example.Mine.desktop']"), ("set", "enabled", self.opt_in[2:-2]),
                     ("set", "enabled", self.opt_in[:-1] + ", 'org.example.Mine.desktop']"),
                     ("set", "enabled", self.opt_in.replace("optin", "tail")), ("restore", "enabled", self.opt_in),
                     ("set",), ("restore", "disabled"), ("restore",),
                     ("restore", "icon-theme", self.theme), ("read", "icon-theme")):
            with self.subTest(args), self.assertRaises(ValueError):
                self.call(*args)
        self.assertEqual(self.user, before)

    def test_stop_restores_and_removes_everything_and_is_safe_twice(self):
        for had_icons in (False, True):
            with self.subTest(had_icons):
                if had_icons:
                    self.guest.ICONS_DIR.mkdir()
                self.call("start")
                self.call("set", "disable-external", "true")
                self.call("set", "icon-theme", self.theme)
                self.call("set", "enabled", self.opt_in)
                self.call("stop")
                self.assertEqual((self.user, self.files()), ({}, []))
                self.assertEqual(self.guest.ICONS_DIR.exists(), had_icons)
                self.assertEqual(self.call("stop"), {"stopped": [], "removed": 0})

    def test_stop_restores_the_keys_with_no_file_or_log_left(self):
        self.call("start")
        self.call("set", "disable-external", "true")
        for path in (*self.guest.search_files(self.KEY), self.guest.search_log(self.KEY)):
            path.unlink()
        self.call("stop")
        self.assertNotIn("disable-external", self.user)

    def test_a_refused_restore_fails_stop_until_it_works(self):
        self.call("start")
        self.call("set", "disable-external", "true")
        self.call("set", "icon-theme", self.theme)
        self.refuse = {"disable-external"}
        with self.assertRaisesRegex(RuntimeError, "disable-external"):
            self.call("stop")
        self.assertNotIn("icon-theme", self.user)
        self.assertEqual(self.files(), ["saved.json"])
        self.refuse = set()
        self.call("stop")
        self.assertEqual((self.user, self.files()), ({}, []))


class Fixture(unittest.TestCase):
    def test_the_plan_can_prove_the_rules(self):
        # Unlisted providers sort by desktop id, so by role; zlate is last without sort-order.
        self.assertEqual(sorted(ROLES), list(ROLES))
        # `optin` stays off until V-SEARCH-ENABLED, so arm() must not wait for it.
        self.assertEqual(set(ROLES), search.LOADED | {"optin"})
        self.assertNotIn("optin", search.LOADED)
        self.assertEqual([query for query, plan in PLAN.items() if "optin" in plan], ["vmoptin"])
        self.assertEqual(set(PLAN["vmoptin"]), {"optin", "tail"})
        self.assertEqual([name for name in APPS.values() if "vmoptin" in name.lower()], [search.OPT_IN_TILE])
        self.assertEqual([query for query in (*PLAN, "vmicon") if query in search.OPT_IN_TILE.lower()], ["vmoptin"])
        self.assertEqual({r.title(): APPS[r] for r in ("burst", "tail", "zlate")}, search.ICONS)
        self.assertGreater(PLAN["vmstuck"]["stuck"][1], search.CALL_TIMEOUT_S)
        self.assertLess(PLAN["vmlate"]["zlate"][1], search.CALL_TIMEOUT_S)
        self.assertEqual([name for name in APPS.values() if "vmicon" in name.lower()], [search.ICON_TILE])
        self.assertNotIn("vmicon", PLAN)
        self.assertGreater(sum("vmcompose" in name.lower() for name in APPS.values()), search.APP_TILES)

    def test_the_limits_are_the_shells(self):
        providers = (ROOT / "crates/shell-common/src/providers.rs").read_text()
        self.assertIn(f"MAX_ROWS: usize = {search.PROVIDER_ROWS};", providers)
        self.assertIn(f"CALL_TIMEOUT_MS: i32 = {search.CALL_TIMEOUT_S * 1000};", providers)
        self.assertIn(f"MAX_RESULTS: usize = {search.APP_TILES};",
                      (ROOT / "crates/shell-gtk/src/overview.rs").read_text())

    def test_the_lane_runs_the_gates_and_defaults_each(self):
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        self.assertTrue('on_tablet("search-gates"' in lane)
        self.assertTrue("for gate in SEARCH_GATES:" in lane)

    def test_the_ledger_cites_every_gate(self):
        rows = {"J": ("journey", (ROOT / "docs/parity/P-OV-04.md").read_text()),
                "V": ("proof", (ROOT / "docs/parity/P-ST-11.md").read_text())}
        for gate in search.GATES:
            kind, row = rows[gate[0]]
            self.assertTrue(f"- {kind}:{gate}\n" in row, gate)


if __name__ == "__main__":
    unittest.main()
