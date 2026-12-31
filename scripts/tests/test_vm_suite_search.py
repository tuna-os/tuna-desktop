#!/usr/bin/env python3
"""Harness logic of the FlatPark suite search journey (scripts/lib/
vm_suite_search.py): the V-SUITE-SEARCH-* assertions of marlin-vm's
report-only suite-search leg.

The journey runs end to end against a fake session, once whole and once per
broken rule, and the guest helper's own parsing and documents are checked. No
guest, Flatpak or GTK qualification: only the VM leg can give that.
"""
import importlib.machinery
import importlib.util
import io
import json
import os
import re
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_guest_agent  # noqa: E402
import vm_suite_search as suite  # noqa: E402

GUEST = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-suite-search"


def load(name, path):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    loader.exec_module(module)
    return module


guest = load("tuna_vm_suite_search", GUEST)
SCHEMA = "org.gnome.desktop.search-providers"
# As Flatpak exports it: the app's own file with DefaultDisabled added.
INI = ("[Shell Search Provider]\nDesktopId=org.tunaos.{0}.desktop\nBusName=org.tunaos.{0}\n"
       "ObjectPath=/org/tunaos/{0}/SearchProvider\nVersion=2\n")
FLATPAK_INI = INI + "DefaultDisabled=true\n"
COMPASS = suite.COMPASS


def read_default_disabled(text):
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder, "provider.ini")
        path.write_text(text)
        return guest.default_disabled(path)


OFFLINE = "error: Unable to load summary from remote flatpark: Could not resolve host: dl.flatpark.org"


class World:
    """The session, its overview and three providers, on a clock of their own."""

    def __init__(self, quirks=()):
        self.quirks, self.now = set(quirks), 1000.0
        self.overview, self.query, self.asked, self.logins = False, "", {}, 0
        self.providers = {app: None for app in suite.APPS}
        self.windows, self.recent, self.serial, self.dialog = {}, {}, 0, True
        self.calls = []
        # gsettings' own text, and when the shell has read the change.
        self.settings = {"enabled": "['org.example.Kept.desktop']", "disabled": "@as []",
                         "disable-external": "false", "sort-order": "['org.gnome.Settings.desktop']"}
        self.opted_in = None
        self.compass, self.clipboard = None, ""
        # The windows grant, and the shell's modal prompt while there is none.
        self.grants, self.prompt = "@as []", False

    def sleep(self, seconds):
        self.now += seconds

    def monotonic(self):
        self.now += 0.01
        return self.now

    # -- the providers -------------------------------------------------------
    def start(self, app, service):
        self.serial += 1
        self.providers[app] = {"owner": f":1.{self.serial}", "instance": str(self.serial), "service": service,
                               "started": self.now + 0.5, "used": self.now, "windowed": False}

    def settle(self):
        """The apps' own exits: 20 s idle as a service, else with the window."""
        for app, p in self.providers.items():
            if p is None or app in self.windows:
                continue
            if "search-only-stays" in self.quirks and not p["windowed"]:
                continue
            if "never-exits" in self.quirks or not p["service"] or self.now - p["used"] > 20:
                if "never-exits" not in self.quirks:
                    self.providers[app] = None

    def ini(self, app):
        return (INI if "not-default-disabled" in self.quirks else FLATPAK_INI).format(app)

    def selected(self, app):
        """The shell's rule (crates/shell-common/src/providers.rs select)."""
        if "only-before-opt-in" in self.quirks:
            return self.opted_in is None
        if "no-exports" in self.quirks:
            return False
        if "not-default-disabled" in self.quirks:
            return True
        return (self.opted_in is not None and self.now >= self.opted_in + 1
                and f"{suite.app_id(app)}.desktop" in self.settings["enabled"])

    def compass_rows(self):
        """What Compass's section lists for the query, or nothing."""
        on = self.quirks & {"compass-always-on", "compass-early"} or (
            "org.tunaos.compass.desktop" in self.settings["enabled"] and "no-exports" not in self.quirks)
        if not on or not self.query or "compass-silent" in self.quirks:
            return []
        self.compass = self.compass or self.now
        # Its first start misses the shell's 5 s; the next search finds it running.
        if self.now < self.compass + 6:
            return []
        secret = self.clipboard and self.query == self.clipboard
        if secret:
            return [f"{self.query} (window)"] if "compass-lists-windows" in self.quirks else []
        if self.query != "settings":
            return []
        rows = ["Compass Settings", "Extension Settings", "Shortcut Settings"]
        if "compass-four-rows" in self.quirks:
            rows.append("Theme Settings")
        if "compass-lists-clipboard" in self.quirks:
            rows[2] = f"Paste {self.clipboard}"
        if "compass-lists-ai" in self.quirks:
            rows[2] = "Settings are preferences (generated)"
        return rows

    def gsettings(self, *command):
        """The guest helper's call_user, for the search-providers schema."""
        program, verb, schema, key, *value = command
        if (schema, key) == ("org.tuna.shell.launcher", "list-windows-allowed-clients"):
            if verb == "set":
                self.grants, = value
            return self.grants
        assert (program, schema) == ("gsettings", SCHEMA), command
        if verb == "get":
            return self.settings[key]
        assert verb == "set" and key == "enabled", command
        self.opted_in = self.now
        if "opt-in-lost" not in self.quirks:
            self.settings[key], = value
        return ""

    def type(self, query):
        self.query, self.asked = query, {}
        self.settle()
        # Started by a search, Compass calls the windows contract; without a
        # grant the call is refused and the user is asked.
        if query and "org.tunaos.compass.desktop" in self.settings["enabled"] \
                and "org.tunaos.compass" not in self.grants:
            self.prompt = True
        for app in suite.APPS if query else ():
            if not self.selected(app):
                continue
            if self.providers[app] is None:
                if f"{app}-not-started" in self.quirks:
                    continue
                self.start(app, True)
            provider = self.providers[app]
            provider["used"] = self.now
            cold = 7 if f"{app}-slow" in self.quirks else 2
            ready = max(self.now, provider["started"] + cold)
            if ready - self.now < 5:  # the shell's call timeout
                self.asked[app] = ready

    def sections(self):
        rows = {}
        for app, ready in self.asked.items():
            name = self.recent.get(app)
            hidden = f"{app}-files-only" in self.quirks or ("second-search-empty" in self.quirks and self.idle_phase())
            if name and self.query in name and self.now >= ready and not hidden:
                rows[suite.APPS[app]] = name
        # Files finds the same document, in its own section above the app's.
        names = [n for n in self.recent.values() if self.query and self.query in n]
        return {**({"Files": names[0]} if names else {}), **rows}

    def idle_phase(self):
        return any(call == "keys-idle" for call in self.calls)

    def buttons(self):
        out, y = [], 100
        for icon, name in self.sections().items():
            out += [(icon, [100, y, 60, 60]), (name, [200, y, 400, 40])]
            y += 72
        rows = self.compass_rows()
        for section in range(2 if "compass-twice" in self.quirks else 1) if rows else ():
            out.append((suite.COMPASS_NAME, [100, y, 60, 60]))
            for name in rows:
                out.append((name, [200, y, 400, 40]))
                y += 44
            y += 28
        return out

    def scene(self):
        self.settle()
        shown = [{"id": n, "app_id": suite.app_id(app)} for n, app in enumerate(self.windows)]
        return {"overview_open": self.overview, "overview_progress": 1.0 if self.overview else 0.0,
                "overview_search": bool(self.query), "session_mode": "gnome", "windows": shown,
                "focused_app_id": shown[-1]["app_id"] if shown else None,
                "layers": [{"namespace": "tuna-shell-overview", "rect": [0, 32, 1280, 700]}]}

    def show(self, app, name):
        self.windows[app] = f"{name} — {suite.APPS[app]}"
        self.providers[app]["windowed"] = True

    # -- the lane's input ----------------------------------------------------
    def keys(self, *names, hold_ms=80):
        self.now += 0.2
        if names == ("meta_l",):
            self.overview = not self.prompt  # a modal dialog keeps Super
        elif names == ("esc",):
            if self.query:
                self.type("")
            else:
                self.overview = False
        elif names == ("alt", "f4"):
            if self.dialog:
                self.dialog = False  # the suite's welcome takes the first one
            elif self.windows:
                app, _ = self.windows.popitem()
                self.providers[app]["used"] = self.now
        elif names[0] == "ctrl":
            if names[1] == "c":
                self.clipboard = self.query
            elif names[1] == "v" and "no-clipboard" not in self.quirks:
                self.type(self.query + self.clipboard)
        else:
            self.type(self.query + names[0])

    def type_text(self, text):
        for char in text:
            self.keys(char)

    def click(self, x, y):
        for (label, rect), icon in zip(self.buttons()[1::2], self.buttons()[::2]):
            if rect[0] <= x < rect[0] + rect[2] and rect[1] <= y - 32 < rect[1] + rect[3]:
                app = next(app for app, name in suite.APPS.items() if name == icon[0])
                if "overview-stays" not in self.quirks or app != "tables":
                    self.overview = False
                self.query = ""
                self.show(app, "Untitled" if f"{app}-wrong-document" in self.quirks else label)

    def frame(self, path):
        if "idle-first" in str(path):
            self.calls.append("keys-idle")
        Path(path).write_bytes(b"")

    def cmd(self, name, **args):
        assert name == "screendump", name
        Path(args["filename"]).write_bytes(b"")

    # -- the guest probes ----------------------------------------------------
    def step(self, failure=None):
        return {"command": "flatpak", "status": 1 if failure else 0, "timed_out": False, "seconds": 3.0,
                "output": failure or ""}

    def run(self, action, *args, timeout=30):
        self.now += 0.2
        self.calls.append(action)
        self.settle()
        if action == "gates-state":
            return {"fixtures": {}, "scene": self.scene()}
        if action == "gates-a11y":
            nodes = [{"role": "push button", "name": n, "toplevel": "Search", "extents": r} for n, r in self.buttons()]
            return {"nodes": nodes, "visited": 10, "scene": self.scene(), "time": self.now}
        return getattr(self, action.replace("-", "_"))(*args)

    def suite_remotes(self):
        flaky = "flaky-download" in self.quirks and self.calls.count("suite-remotes") == 1
        return {"attempts": [self.step(OFFLINE if "offline" in self.quirks or flaky else None), self.step()]}

    def suite_install(self, app, _seconds):
        return self.step("error: apply_extra script failed, exit status 256" if f"{app}-broken" in self.quirks
                         else None)

    def suite_inventory(self):
        gone = "offline" in self.quirks
        apps = {}
        for app in suite.APPS:
            missing = gone or f"{app}-broken" in self.quirks
            origin = "tuna-os" if f"{app}-elsewhere" in self.quirks else "flatpark"
            keys = ("ref", "commit", "origin", "ini", "default_disabled", "service")
            apps[app] = dict.fromkeys(keys) if missing else {
                "ref": f"app/{suite.app_id(app)}/x86_64/stable", "commit": "ab" * 32, "origin": origin,
                "ini": None if "no-ini" in self.quirks else self.ini(app),
                "default_disabled": None if "no-ini" in self.quirks else read_default_disabled(self.ini(app)),
                "service": None if "no-service" in self.quirks else "[D-BUS Service]"}
        missing = gone or "compass-broken" in self.quirks
        apps[COMPASS] = {"ref": None if missing else "app/org.tunaos.compass/x86_64/stable",
                         "commit": None if missing else "cd" * 32, "origin": None if missing else "flatpark",
                         "ini": None if missing else "[Shell Search Provider]", "service": None if missing or
                         "compass-no-service" in self.quirks else "[D-BUS Service]",
                         "default_disabled": None if missing else "compass-always-on" not in self.quirks}
        remote = {"url": suite.FLATPARK_URL, "gpg-verify": "false" if "unsigned" in self.quirks else "true"}
        return {"apps": apps, "remotes": {} if gone else {"flatpark": remote}, "installed": "", "free_mib": 9000}

    def suite_state(self):
        rows = {}
        for app, p in self.providers.items():
            row = {"activatable": f"{app}-not-started" not in self.quirks, "owner": None, "pid": None,
                   "sandbox": None, "processes": []}
            if p is not None:
                name = "org.example.Other" if "wrong-sandbox" in self.quirks else suite.app_id(app)
                row.update(owner=p["owner"], pid=40, sandbox={"application": name, "instance": p["instance"]},
                           processes=[{"pid": 41, "comm": "bwrap", "service": p["service"], "started": p["started"]},
                                      {"pid": 42, "comm": app, "started": p["started"],
                                       "service": p["service"] and "not-a-service" not in self.quirks}])
            rows[app] = row
        rows[COMPASS] = {"activatable": True, "owner": self.compass and ":1.99", "pid": None, "processes": [],
                         "sandbox": self.compass and {"application": "org.example.Other" if "compass-impostor" in
                                                      self.quirks else "org.tunaos.compass", "instance": "99"}}
        return {"now": self.now, "providers": rows}

    def suite_session(self):
        exports = [] if "no-exports" in self.quirks else ["/var/lib/flatpak/exports/share/"]
        return {"data_dirs": [*exports, "/usr/share"], **self.suite_state()}

    def suite_enable(self, *apps):
        with mock.patch.object(guest, "call_user", self.gsettings):
            return guest.enable(apps)

    def suite_allow_windows(self):
        with mock.patch.object(guest, "call_user", self.gsettings):
            return guest.allow_windows()

    def suite_document(self, app, title):
        self.made = suite.file_name(app, title)
        return {"path": self.made}

    def suite_open(self, app, title):
        if f"{app}-never-opens" not in self.quirks:
            self.start(app, False)
            self.show(app, suite.file_name(app, title))
            self.recent[app] = suite.file_name(app, title)
        return {}

    def suite_titles(self):
        return {"titles": ["Top Bar", *self.windows.values()]}

    def log_in_again(self):
        if "no-login" in self.quirks:
            raise RuntimeError("the suite-search logout never returned to the login screen")
        self.logins += 1


def run_world(*quirks):
    world, world.records = World(quirks), {}
    with tempfile.TemporaryDirectory() as out, mock.patch("time.sleep", world.sleep), \
            mock.patch("time.monotonic", world.monotonic):
        suite.run(world, world, out, lambda name, ok, detail: world.records.__setitem__(name, (ok, detail)),
                  lambda _path: None, world.log_in_again)
        folder = Path(out, "suite-search")
        world.files = {path.name: path.read_text() for path in folder.glob("*.json")}
    return world


def failed(world):
    return {name.removeprefix("V-SUITE-SEARCH-") for name, (ok, _) in world.records.items() if not ok}


class EndToEnd(unittest.TestCase):
    def test_every_assertion_passes_on_a_suite_that_behaves(self):
        world = run_world()
        self.assertEqual({n: d for n, (ok, d) in world.records.items() if not ok}, {})
        self.assertEqual(tuple(world.records), suite.GATES)
        self.assertEqual(world.logins, 1)
        self.assertEqual((world.overview, world.windows), (False, {}))
        self.assertIn("its provider not running before", world.records["V-SUITE-SEARCH-DECKS"][1])
        self.assertLessEqual({"install.json", "session.json", "letters-search.json", "tables-search.json",
                              "decks-search.json", "idle.json", "steps.json",
                              "before-opt-in.json", "enabled.json"}, set(world.files))
        # Evidence names each installed ref, commit and origin.
        saved = json.loads(world.files["install.json"])["inventory"]["apps"]["tables"]
        self.assertEqual((saved["origin"], saved["commit"]), ("flatpark", "ab" * 32))

    def test_each_broken_rule_fails_only_its_own_assertion(self):
        cases = {"unsigned": ("INSTALL", "gpg-verify=false"),
                 "no-ini": ("INSTALL", "exports no search provider .ini"),
                 "no-service": ("INSTALL", "exports no D-Bus service file"),
                 "letters-files-only": ("LETTERS", "in Letters's own section"),
                 "letters-never-opens": ("LETTERS", "never opened its document"),
                 "tables-slow": ("TABLES", "after the search began"),
                 "overview-stays": ("TABLES", "left the overview open"),
                 "decks-wrong-document": ("DECKS", "did not open its document"),
                 "wrong-sandbox": ("ACTIVATION", "org.example.Other"),
                 "not-a-service": ("ACTIVATION", "runs as its D-Bus service"),
                 "search-only-stays": ("IDLE", "the last search ended; it was left running"),
                 "second-search-empty": ("IDLE", "the second search"),
                 "compass-broken": ("COMPASS", "apply_extra script failed"),
                 "compass-no-service": ("COMPASS", "exports no D-Bus service file"),
                 "compass-always-on": ("COMPASS", "not off by default"),
                 "compass-early": ("COMPASS", "shows Compass before it was enabled"),
                 "compass-silent": ("COMPASS", "in 'enabled': yes"),
                 "compass-four-rows": ("COMPASS", "shows 4 rows"),
                 "compass-twice": ("COMPASS", "shows 2 Compass sections"),
                 "compass-lists-windows": ("COMPASS", "answered the title of an open window"),
                 "compass-lists-clipboard": ("COMPASS", "private or generated"),
                 "compass-lists-ai": ("COMPASS", "private or generated"),
                 "compass-impostor": ("COMPASS", "org.example.Other"),
                 "no-clipboard": ("COMPASS", "the clipboard never held")}
        for quirk, (gate, message) in cases.items():
            with self.subTest(quirk):
                world = run_world(quirk)
                self.assertEqual(failed(world), {gate}, world.records)
                self.assertIn(message, world.records[f"V-SUITE-SEARCH-{gate}"][1])

    def test_the_providers_are_opted_in_as_in_settings(self):
        world = run_world()
        seen = json.loads(world.files["before-opt-in.json"])
        self.assertEqual((seen["started"], seen["error"]), ([], None))
        saved = json.loads(world.files["enabled.json"])
        self.assertEqual(saved["before"]["enabled"], ["org.example.Kept.desktop"])
        self.assertEqual(saved["after"]["enabled"], ["org.example.Kept.desktop", *(
            f"org.tunaos.{app}.desktop" for app in suite.APPS)])
        self.assertEqual(saved["default_disabled"], dict.fromkeys(suite.APPS, True))
        self.assertEqual(world.logins, 1)

    def test_compass_is_searched_before_and_after_it_is_enabled(self):
        world = run_world()
        saved = json.loads(world.files["compass.json"])
        # Only Compass's own gate switches it on, after the suite's.
        self.assertNotIn("org.tunaos.compass.desktop",
                         json.loads(world.files["enabled.json"])["after"]["enabled"])
        self.assertNotIn("org.tunaos.compass.desktop", saved["enabled"]["before"]["enabled"])
        self.assertIn("org.tunaos.compass.desktop", saved["enabled"]["after"]["enabled"])
        # Window access is granted first: its prompt is modal, and a refused
        # Compass could list no window for the last search to catch.
        self.assertEqual(world.grants, "['org.tunaos.compass']")
        self.assertEqual(saved["windows_grant"]["after"], ["org.tunaos.compass"])
        self.assertFalse(world.prompt)
        # The query it answers is one that showed nothing before.
        off = {row["query"]: row for row in saved["searches"] if not row["enabled"]}
        self.assertEqual((saved["answered"], off["settings"]["sections"]), ("settings", 0))
        on = [row for row in saved["searches"] if row["enabled"]]
        self.assertEqual([(row["sections"], len(row["rows"])) for row in on if row["query"] == "settings"], [(1, 3)])
        # The last search is for what the window and the clipboard hold.
        self.assertEqual((on[-1]["query"], on[-1]["sections"]), (world.clipboard, 0))
        self.assertEqual(world.windows, {})

    def test_an_app_that_did_not_install_is_not_opted_in(self):
        after = json.loads(run_world("decks-broken").files["enabled.json"])["after"]["enabled"]
        self.assertNotIn("org.tunaos.decks.desktop", after)
        self.assertIn("org.tunaos.tables.desktop", after)

    def test_a_provider_that_never_starts_is_diagnosed_in_the_message(self):
        cases = {"opt-in-lost": "(shell's XDG_DATA_DIRS has Flatpak's exports: yes; DefaultDisabled: yes; "
                                "in 'enabled': no)",
                 "no-exports": "(shell's XDG_DATA_DIRS has Flatpak's exports: no; DefaultDisabled: yes; "
                               "in 'enabled': yes)"}
        for quirk, why in cases.items():
            with self.subTest(quirk):
                world = run_world(quirk)
                self.assertEqual(failed(world), {"LETTERS", "TABLES", "DECKS", "ACTIVATION", "IDLE", "COMPASS"})
                self.assertIn(why, world.records[suite.COMPASS_GATE][1])
                self.assertIn(f"has no service process {why}", world.records["V-SUITE-SEARCH-TABLES"][1])
                # All three apps' reasons survive the record's 900 characters.
                self.assertEqual(world.records[suite.ACTIVATION][1].count(why), 3)

    def test_the_search_before_the_opt_in_is_no_activation_evidence(self):
        world = run_world("not-default-disabled")
        self.assertEqual(failed(world), set(), world.records)
        self.assertEqual(json.loads(world.files["before-opt-in.json"])["started"], list(suite.APPS))
        self.assertEqual(json.loads(world.files["enabled.json"])["default_disabled"],
                         dict.fromkeys(suite.APPS, False))
        # Providers that only that search started prove nothing.
        world = run_world("only-before-opt-in")
        self.assertEqual(json.loads(world.files["before-opt-in.json"])["started"], list(suite.APPS))
        self.assertEqual(failed(world), {"LETTERS", "TABLES", "DECKS", "ACTIVATION", "IDLE"})
        self.assertIn("did not start org.tunaos.letters", world.records[suite.ACTIVATION][1])

    def test_a_provider_the_bus_cannot_start_is_named(self):
        world = run_world("tables-not-started")
        self.assertEqual(failed(world), {"TABLES", "ACTIVATION"})
        self.assertIn("did not start org.tunaos.tables, which the session bus cannot activate",
                      world.records[suite.ACTIVATION][1])

    def test_an_outage_is_not_mistaken_for_a_product_failure(self):
        world = run_world("offline")
        self.assertEqual(tuple(world.records), suite.GATES)
        self.assertEqual(len(failed(world)), len(suite.GATES))
        self.assertIn("network or remote failure, not a product failure", world.records[suite.INSTALL][1])
        self.assertIn("Could not resolve host", world.records[suite.INSTALL][1])
        self.assertEqual(world.calls.count("suite-remotes"), 2)  # one retry
        self.assertEqual(world.logins, 0)
        for name in suite.GATES[1:]:
            self.assertIn("not reached", world.records[name][1])

    def test_one_failed_download_is_retried(self):
        world = run_world("flaky-download")
        self.assertEqual(failed(world), set())
        self.assertEqual(world.calls.count("suite-remotes"), 2)

    def test_an_app_that_does_not_install_leaves_the_others_running(self):
        for quirk, message in (("decks-broken", "apply_extra script failed"), ("decks-elsewhere", "'tuna-os'")):
            with self.subTest(quirk):
                world = run_world(quirk)
                self.assertEqual(failed(world), {"INSTALL", "DECKS"})
                self.assertIn(message, world.records[suite.INSTALL][1])
                self.assertNotIn("not a product failure", world.records[suite.INSTALL][1])

    def test_a_session_that_never_returns_fails_what_it_did_not_reach(self):
        world = run_world("no-login")
        self.assertEqual(failed(world), {name.removeprefix("V-SUITE-SEARCH-") for name in suite.GATES[1:]})
        self.assertIn("never returned to the login screen", world.records[suite.IDLE][1])

    def test_an_app_that_never_exits_is_reported_and_left_running(self):
        world = run_world("never-exits")
        self.assertIn("left running", world.records["V-SUITE-SEARCH-LETTERS"][1])
        self.assertTrue(all(world.providers.values()))


class Observations(unittest.TestCase):
    def test_a_row_belongs_to_the_section_whose_icon_is_beside_it(self):
        shown = [("Letters", (400, 20, 145, 145)),  # an app tile, above and to the right
                 ("Files", (100, 200, 60, 60)), ("a.md", (200, 200, 400, 40)),
                 ("Letters", (100, 272, 60, 60)), ("a.md", (200, 272, 400, 40)), ("b.md", (200, 316, 400, 40))]
        self.assertEqual(suite.own_rows(shown, "letters", "a.md"), [(200, 272, 400, 40)])
        self.assertEqual(suite.own_rows(shown, "letters", "b.md"), [(200, 316, 400, 40)])
        self.assertEqual(suite.own_rows(shown[:3], "letters", "a.md"), [])

    def test_a_compass_section_is_its_icon_with_its_own_rows(self):
        shown = [("Compass", (400, 20, 145, 145)),  # an app tile alone
                 ("Settings", (100, 200, 60, 60)), ("Compass", (200, 200, 400, 40)),  # another provider's row
                 ("Compass", (100, 272, 60, 60)), ("Compass", (200, 272, 400, 40)), ("About", (200, 316, 400, 40)),
                 ("Tail", (100, 372, 60, 60)), ("other", (200, 372, 400, 40))]
        self.assertEqual(suite.compass_section(shown), (1, [(200, 272, 400, 40), (200, 316, 400, 40)]))
        self.assertEqual(suite.compass_section(shown[:3]), (0, []))
        self.assertEqual(suite.compass_section([]), (0, []))

    def test_compass_rows_are_read_with_their_descriptions(self):
        def node(role, name, *extents):
            return {"role": role, "name": name, "toplevel": "Search", "extents": list(extents)}
        nodes = [node("push button", "Compass", 100, 100, 60, 60), node("label", "Compass", 105, 140, 50, 15),
                 node("push button", "Settings", 200, 100, 400, 40), node("label", "Open vmsecret", 250, 120, 90, 15),
                 node("push button", "Tail", 100, 172, 60, 60), node("push button", "vmsecret", 200, 172, 400, 40)]
        seen = suite.compass_seen(nodes)
        self.assertEqual(seen, {"sections": 1, "rows": [["Settings", "Open vmsecret"]]})
        self.assertEqual(suite.compass_problems({"sections": 1, "rows": [["Settings"]]}, "vmsecret"), [])
        self.assertIn("private or generated", suite.compass_problems(seen, "vmsecret")[0])
        self.assertIn("private or generated", suite.compass_problems(
            {"sections": 1, "rows": [["An answer", "Generated on this computer"]]}, "vmsecret")[0])
        self.assertEqual(len(suite.compass_problems({"sections": 2, "rows": [["a"]] * 4}, "vmsecret")), 2)

    def test_no_compass_query_shows_its_app_tile(self):
        # A tile is a button called Compass too. Its desktop entry's words:
        words = "compass application launcher search command palette org.tunaos.compass"
        for query in suite.COMPASS_QUERIES:
            self.assertRegex(query, r"^[a-z]+$")
            self.assertNotIn(query, words)

    def test_titles_are_unique_typeable_and_accepted_by_the_guest(self):
        titles = suite.titles_for("0123456789abcdef" * 2)
        self.assertEqual(len(set(titles.values())), 3)
        for title in titles.values():
            self.assertRegex(title, guest.TITLE)
            self.assertNotIn(title, [t for t in titles.values() if t is not title])

    def test_a_process_older_than_the_search_was_not_started_by_it(self):
        def value(now, started=None):
            row = {"activatable": True, "owner": started and ":1.2", "pid": 9,
                   "sandbox": {"application": "org.tunaos.decks", "instance": "7"},
                   "processes": [{"comm": "decks", "service": True, "started": started}]}
            return {"now": now, "providers": {"decks": row}}
        self.assertEqual(suite.start_problems("decks", value(10), value(20, 12)), [])
        self.assertIn("before the search", suite.start_problems("decks", value(10), value(20, 4))[0])
        self.assertIn("already had an owner", suite.start_problems("decks", value(10, 4), value(20, 4))[0])

    def test_a_timeout_is_the_networks_and_a_failed_script_is_not(self):
        base = {"status": None, "timed_out": True, "seconds": 420, "output": ""}
        self.assertIn("not a product failure", suite.attempt_problem("installing x", base))
        script = {"status": 1, "timed_out": False, "seconds": 9, "output": "error: No space left on device"}
        self.assertNotIn("not a product failure", suite.attempt_problem("installing x", script))
        self.assertIsNone(suite.attempt_problem("installing x", {**base, "status": 0}))


class Guest(unittest.TestCase):
    def test_host_and_guest_agree_on_the_apps(self):
        self.assertEqual(guest.APPS, suite.EXTENSIONS)
        self.assertEqual(list(suite.APPS), list(guest.APPS))

    def test_compass_has_its_own_bus_name(self):
        self.assertEqual(guest.COMPASS, suite.COMPASS)
        self.assertEqual(guest.app_id("compass"), suite.app_id("compass"))
        self.assertEqual([guest.bus_name(app) for app in ("letters", "compass")],
                         ["org.tunaos.letters", "org.tunaos.compass.SearchProvider"])
        with self.assertRaises(ValueError):
            guest.app_id("other")

    def test_the_inventory_reads_compass_exports_by_their_own_names(self):
        with tempfile.TemporaryDirectory() as folder:
            exports = Path(folder)
            for path, text in (("gnome-shell/search-providers/org.tunaos.compass.search-provider.ini",
                                FLATPAK_INI.format("compass")),
                               ("dbus-1/services/org.tunaos.compass.SearchProvider.service", "[D-BUS Service]\n")):
                (exports / path).parent.mkdir(parents=True)
                (exports / path).write_text(text)
            ok = {"status": 0, "output": "x\n"}
            with mock.patch.multiple(guest, EXPORTS=exports, FLATPAK=exports, attempt=lambda *a, **k: ok), \
                    mock.patch.object(guest.os, "statvfs", return_value=mock.Mock(f_bavail=1, f_frsize=1)):
                facts = guest.inventory()["apps"]["compass"]
        self.assertEqual((facts["service"], facts["default_disabled"]), ("[D-BUS Service]\n", True))

    def test_the_remote_is_flatparks_own_and_verified(self):
        self.assertTrue(guest.REMOTES["flatpark"].startswith(suite.FLATPARK_URL))
        source = GUEST.read_text()
        self.assertNotIn("no-gpg-verify", source)
        settings = guest.remote_settings('[core]\nmode=bare-user-only\n[remote "flatpark"]\nurl=https://dl.flatpark.org/'
                                         '\ngpg-verify=true\ngpg-verify-summary=true\nxa.title=100%\n')
        self.assertEqual(settings, {"flatpark": {"url": suite.FLATPARK_URL, "gpg-verify": "true",
                                                 "gpg-verify-summary": "true"}})

    def test_the_opt_in_keeps_entries_and_adds_no_duplicate(self):
        world = World()
        world.settings["enabled"] = "['org.example.Kept.desktop', 'org.tunaos.tables.desktop']"
        with mock.patch.object(guest, "call_user", world.gsettings):
            value = guest.enable(["letters", "tables"])
            self.assertEqual(value["after"], {
                "enabled": ["org.example.Kept.desktop", "org.tunaos.tables.desktop", "org.tunaos.letters.desktop"],
                "disabled": [], "disable-external": False, "sort-order": ["org.gnome.Settings.desktop"]})
            self.assertEqual(guest.enable(["letters", "tables"])["after"], value["after"])
            world.settings["enabled"] = "@as []"
            self.assertEqual(guest.enable(["decks"])["after"]["enabled"], ["org.tunaos.decks.desktop"])
            with self.assertRaises(ValueError):
                guest.enable(["decks", "other"])

    def test_default_disabled_is_read_as_the_shell_reads_it(self):
        ini = INI.format("letters")
        self.assertIs(read_default_disabled(FLATPAK_INI.format("letters")), True)
        # Flatpak's key comes last, past the text the inventory keeps.
        self.assertIs(read_default_disabled(ini + "# note\n" * 200 + "DefaultDisabled=true\n"), True)
        self.assertIs(read_default_disabled(ini), False)
        self.assertIs(read_default_disabled(ini + "DefaultDisabled=false\n"), False)
        self.assertIsNone(read_default_disabled("no key file"))
        self.assertIsNone(guest.default_disabled(Path("/nonexistent/provider.ini")))

    def test_a_bounded_attempt_reports_its_end(self):
        self.assertEqual(guest.attempt("sh", "-c", "echo no >&2; exit 3", timeout=10)["status"], 3)
        slow = guest.attempt("sh", "-c", "echo pulling; exec sleep 30", timeout=0.5)
        self.assertEqual((slow["timed_out"], slow["status"], slow["output"]), (True, None, "pulling\n"))

    def test_a_process_start_is_read_past_a_hostile_name(self):
        stat = "42 (a ) b) S " + " ".join(str(n) for n in range(4, 53))
        self.assertEqual(guest.started_at(stat, 2), 11.0)

    def test_the_presentation_is_a_whole_package(self):
        with zipfile.ZipFile(io.BytesIO(guest.content("decks", "vmtitle"))) as archive:
            self.assertIsNone(archive.testzip())
            names = archive.namelist()
            for name in names:
                ET.fromstring(archive.read(name))
            self.assertIn(b"vmtitle", archive.read("ppt/slides/slide1.xml"))
        self.assertEqual(names[0], "[Content_Types].xml")
        self.assertIn(b"# vmtitle", guest.content("letters", "vmtitle"))
        self.assertIn(b"vmtitle,1", guest.content("tables", "vmtitle"))


class Wiring(unittest.TestCase):
    def test_suite_actions_reach_the_suite_helper(self):
        actor = vm_guest_agent.GuestAgent.__new__(vm_guest_agent.GuestAgent)
        actor.poisoned, actor.pending_guest_pid, actor.guest_exec_state = False, None, "none"
        started = []

        def command(name, **kwargs):
            if name == "guest-exec":
                started.append((kwargs["path"], kwargs["arg"]))
                return {"pid": 5}
            return {"exited": True, "exitcode": 0, "out-data": "e30="}
        with mock.patch.object(actor, "command", side_effect=command):
            actor.run("suite-install", "decks", 9)
        self.assertEqual(started, [("/usr/libexec/tuna-vm-suite-search", ["suite-install", "decks", "9"])])

    def test_the_image_carries_the_helper(self):
        image = (GUEST.parent / "Containerfile").read_text()
        self.assertIn("COPY packaging/marlin/vm-lane/tuna-vm-suite-search /usr/libexec/tuna-vm-suite-search\n", image)
        self.assertRegex(image, r"chmod 0755 (?:[^&]|\\\n)*/usr/libexec/tuna-vm-suite-search")
        self.assertTrue(os.access(GUEST, os.X_OK))

    def test_the_lane_fails_every_assertion_it_never_reached(self):
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        self.assertRegex(lane, r'(?s)if a\.profile == "suite-search":\n\s+from vm_suite_search import GATES as '
                               r'SUITE_SEARCH_GATES\n\s+for gate in SUITE_SEARCH_GATES:\n\s+results\.setdefault\(gate, '
                               r'\(False,')

    def test_the_new_session_starts_after_the_old_one_is_gone(self):
        lane = load("tuna_vm_lane_suite", ROOT / "scripts" / "tuna-vm-lane")
        calls, managers = [], ["active", "deactivating", "inactive"]

        def run(action):
            calls.append(action)
            return {"manager": managers.pop(0)} if action == "suite-logged-out" else {}
        agent = mock.Mock(run=run)
        with mock.patch.object(lane, "tuna_greeter_ready", side_effect=[False, True]), \
                mock.patch.object(lane.time, "sleep"), \
                mock.patch.object(lane, "log_in_again", side_effect=lambda *a: calls.append("login")):
            lane.log_out_and_in(None, agent, "/out", "/serial", "suite-search")
        self.assertEqual(calls, ["logout", "greeter", "greeter", *["suite-logged-out"] * 3, "login"])

    def test_no_ledger_row_cites_an_assertion_that_has_not_run(self):
        for row in (ROOT / "docs" / "parity").glob("*.md"):
            self.assertIsNone(re.search(r"(?m)^- \w+:V-SUITE-SEARCH-", row.read_text()), row.name)


if __name__ == "__main__":
    unittest.main()
