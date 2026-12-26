"""V-NOTIFY-SETTINGS' judgement and drive against a scripted session with
Settings open on it, and the guest probe's gates-notify-panel; no VM."""
import ast
import copy
import json
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
sys.path.insert(0, str(ROOT / "scripts/tests"))
import test_vm_notify_app as app_tests
import vm_notify_app as app
import vm_notify_settings as gate

FAST = {"POLL": 0, "SETTLE": 0, "WRITE_TIMEOUT": 0.05, "SWITCH_TIMEOUT": 0.05, "LOCK_TIMEOUT": 0.05,
        "LOCK_SHOW_TIMEOUT": 0.05, "LOCK_WATCH": 0.01, "TAB_LIMIT": 5, "DND_WATCH": 0.01, "REGISTER_TIMEOUT": 0.5}
APP_FAST = {"POLL": 0, "SETTLE": 0, "SHOW_TIMEOUT": 0.05, "GONE_TIMEOUT": 0.05, "WATCH": 0.01,
            "MENU_TIMEOUT": 0.05, "RECOVER_TIMEOUT": 0.05}
WINDOW = [100, 50, 900, 600]
PROBE = app_tests.load_guest()
# The probe's error for a tree read before the application is on the bus.
UNREGISTERED = "RuntimeError: RuntimeError: the application's accessibility root is not unique"
KEYS = ("enable", "enable-sound-alerts", "show-banners", "force-expanded", "show-in-lock-screen",
        "details-in-lock-screen")


class Session:
    """An installed session: stock Settings' Notifications panel, and the
    shell's banners, date menu and lock screen under the stored keys. `fault`
    breaks one link. The lock-screen switches start scrolled out of view."""

    def __init__(self, fault=None):
        self.fault = fault
        self.locked, self.mode, self.menu = False, 0, False
        self.settings, self.page, self.scrolled, self.focus = False, False, False, None
        self.policy = {role: {**dict.fromkeys(KEYS, "true"), "force-expanded": "false",
                              "details-in-lock-screen": "false"}
                       for role in ("plain", "control")}
        self.banners = "true"  # the global show-banners
        self.lock_all = "true"  # the global show-in-lock-screen
        self.unlocks = 0
        self.inputs, self.queue, self.listed, self.locked_sources = [], [], [], {}
        self.dumps, self.stopped, self.key = 0, 0, None
        self.tree_reads = 0

    def name(self, role):
        return f"App {role} {self.key[:8]}"

    def on(self, role, key):
        # A shell that reads no key keeps the default.
        ignored = {"disable-ignored": "enable", "banners-ignored": "show-banners",
                   "lock-ignored": "show-in-lock-screen"}.get(self.fault)
        return key == ignored or self.policy[role][key] == "true"

    def expanded(self, role):
        if self.fault == "control-expanded" and role == "control":
            return True
        return self.fault != "content-ignored" and self.policy[role]["force-expanded"] == "true"

    # QMP
    def cmd(self, command, **_):
        assert command == "input-send-event", command

    def keys(self, *keys):
        self.inputs.append(keys)
        if keys == ("meta_l", "v"):
            self.menu = True
        elif keys == ("esc",):
            self.menu = False
        elif keys == ("meta_l", "l"):
            self.locked = self.fault != "no-lock"
        elif keys == ("tab",) and self.fault != "tab-stuck":
            self.scrolled, self.focus = True, gate.SWITCHES["show-in-lock-screen"]
        elif keys == ("alt", "left") and self.fault != "back-dead":
            self.page, self.scrolled, self.focus = False, False, None
        elif keys in (("ctrl",), ("shift",)):
            self.mode = 0

    def password_unlock(self):
        self.locked, self.mode, self.locked_sources = False, 0, {}
        self.unlocks += 1

    def click(self, x, y):
        for node in self.settings_nodes():
            box = node["extents"]
            left, top = WINDOW[0] + box[0], WINDOW[1] + box[1]
            if not (left <= x < left + box[2] and top <= y < top + box[3]):
                continue
            if not self.page and node["name"] == self.name("plain") and self.fault != "row-dead":
                self.page = True
                return
            if node["role"] == "switch" and not self.page:
                if box[1] == 240:
                    if self.fault != "lock-all-dead":
                        self.lock_all = "false" if self.lock_all == "true" else "true"
                elif self.fault != "dnd-dead":
                    self.banners = "false" if self.banners == "true" else "true"
                return
            if node["role"] == "switch":
                key = next(k for k, subtitle in gate.SWITCHES.items() if subtitle == node["description"])
                dead = {"sound-dead": "enable-sound-alerts", "content-dead": "force-expanded",
                        "details-dead": "details-in-lock-screen"}.get(self.fault)
                if self.fault != "switch-dead" and key != dead:
                    role = "control" if self.fault == "wrong-app" else "plain"
                    self.policy[role][key] = "false" if self.policy[role][key] == "true" else "true"
                return

    def settings_nodes(self):
        def node(role, name, depth, top, **extra):
            return {"role": role, "name": name, "depth": depth, "description": "", "focused": False,
                    "checked": False, "extents": [20, top, 300, 30], **extra}
        if not self.page:
            return [node("list item", "", 3, 100), node("label", self.name("plain"), 4, 100),
                    node("list item", "", 3, 140), node("label", self.name("control"), 4, 140),
                    node("list item", "", 3, 200), node("label", gate.DND_LABEL, 4, 200),
                    node("switch", "", 4, 200, checked=self.banners == "false"),
                    node("list item", "", 3, 240), node("label", gate.LOCK_LABEL, 4, 240),
                    node("switch", "", 4, 240, checked=self.lock_all == "true")]
        nodes = []
        for index, (key, subtitle) in enumerate(gate.SWITCHES.items()):
            top = 80 + 80 * index
            if key.endswith("in-lock-screen") and not self.scrolled:
                top = 700 + index
            title = {"enable": "Notifications", "enable-sound-alerts": "Sound",
                     "force-expanded": "Show Content",
                     "details-in-lock-screen": "Show Content"}.get(key, "Show Banners")
            nodes += [node("list item", title, 3, top, focused=self.focus == subtitle),
                      node("label", title, 4, top), node("label", subtitle, 4, top),
                      node("switch", title, 4, top, description=subtitle, checked=self.policy["plain"][key] == "true")]
        if self.fault == "switch-twice":
            nodes.append(dict(nodes[3]))
        return nodes

    # The guest agent
    def run(self, action, *args, timeout=30):
        if action == "inventory":
            return {"state": {"locked": self.locked, "power_save_mode": self.mode, "idle_blank_alpha": 0}}
        if action.startswith("gates-a11y"):
            return self.tree(action == "gates-a11y-whole")
        assert action == "gates-notify-panel", action
        operation, self.key, *rest = args
        if operation == "start":
            if self.fault == "start-fails":
                return {"gates_error": "RuntimeError: no schema"}
            return {"names": {role: self.name(role) for role in self.policy}}
        if operation == "send":
            _, title, body, _ = rest
            if not (PROBE.TEXT.fullmatch(title) and PROBE.NOTIFY_APP_BODY.fullmatch(body)):
                return {"gates_error": "ValueError: invalid lock notification"}
            self.send(*rest)
            return {"id": 1}
        if operation == "settings":
            if self.settings:  # as the probe's start_settings
                return {"gates_error": "RuntimeError: Settings is already running"}
            self.settings, self.page, self.scrolled, self.focus = True, False, False, None
            return {"pid": 7}
        if operation == "tree":
            assert self.settings
            self.tree_reads += 1
            if self.fault == "never-registers":
                return {"gates_error": UNREGISTERED}
            if self.fault == "registers-late" and self.tree_reads <= 3:
                time.sleep(0.03)  # together longer than SWITCH_TIMEOUT
                return {"gates_error": UNREGISTERED}
            if self.fault == "settings-exits":
                return {"gates_error": "RuntimeError: 0 Settings processes, not one"}
            return {"nodes": self.settings_nodes(),
                    "scene": {"focused": 3, "windows": [{"id": 3, "app_id": "org.gnome.Settings", "rect": WINDOW}]}}
        if operation == "observe":
            return {"settings": {role: dict(keys) for role, keys in self.policy.items()},
                    "global": {"show-banners": self.banners, "show-in-lock-screen": self.lock_all}}
        if operation == "clear":
            self.listed, self.queue, self.locked_sources = [], [], {}
            return {"closed": 0}
        if operation == "close":
            if self.fault == "close-fails":
                return {"gates_error": "RuntimeError: Settings survived"}
            self.settings = False
            return {"closed": []}
        assert operation == "stop", operation
        self.stopped += 1
        if self.fault == "cleanup-fails":
            return {"restored": False, "errors": ["CalledProcessError: gsettings"]}
        return {"restored": True, "errors": []}

    def send(self, role, title, body, _urgency):
        if self.locked:
            everywhere = self.lock_all == "true" or self.fault == "lock-all-ignored"
            if everywhere and self.on(role, "enable") and self.on(role, "show-in-lock-screen"):
                self.locked_sources[role] = (title, body)
            return
        if not self.on(role, "enable"):
            return
        held = self.banners == "false" and self.fault != "dnd-ignored"
        if not (held and self.fault == "dnd-drops"):
            self.listed.append((role, title, body))
        silenced = self.fault == "sound-silences-banner" and self.policy[role]["enable-sound-alerts"] == "false"
        stuck = self.fault == "dnd-stuck" and title.startswith(gate.WORDS["dnd-off"])
        if self.on(role, "show-banners") and not (held or silenced or stuck):
            self.queue.append((title, body, self.expanded(role)))

    def tree(self, whole):
        def node(name, toplevel, showing=True):
            return {"role": "label", "name": name, "toplevel": toplevel, "depth": 3, "description": "",
                    "extents": [10, 10, 100, 20], **({"showing": showing} if whole else {})}
        nodes = []
        if self.locked:
            if not (self.fault == "no-frame" and self.lock_all == "false"):
                nodes.append(node("12:00", "Lock Screen"))
            for role, (title, body) in self.locked_sources.items():
                nodes.append(node(self.name(role), "Lock Screen"))
                detailed = self.policy[role]["details-in-lock-screen"] == "true" and self.fault != "details-ignored"
                if detailed or self.fault == "details-always":
                    nodes.append(node(f"{title} {body}", "Lock Screen"))
            if whole and self.fault == "hidden-node":
                nodes.append(node(self.name("plain"), "App Grid", showing=False))
            if whole:  # the closed date menu keeps what it still lists
                nodes += [node(self.name(role), "Top Bar", showing=False) for role, _, _ in self.listed]
        elif self.menu:
            nodes.append(node("Previous month", "Top Bar"))
            newest = {role: (title, body) for role, title, body in self.listed
                      if self.on(role, "enable") or self.fault == "card-stays"}
            for title, body in newest.values():
                nodes += [node(title, "Top Bar"), node(body, "Top Bar")]
        elif self.queue:
            title, body, expanded = self.queue[0]
            nodes += [node(title, "Notifications"), node(body, "Notifications")]
            if expanded:
                nodes[-1]["extents"] = [10, 10, 100, 120]
                nodes.append(node("Reply", "Notifications"))
            self.dumps += 1
            if self.dumps >= 2:
                self.queue.pop(0)
                self.dumps = 0
        lost = [{"error": "GLib.Error"}] if self.fault == "partial-tree" else []
        return {"nodes": nodes, "scene": {"locked": self.locked, "layers": []},
                **({"lost": lost} if whole else {})}


def drive(session):
    records, error = [], None
    with patch.multiple(gate, **FAST), patch.multiple(app, **APP_FAST), tempfile.TemporaryDirectory() as evidence:
        try:
            gate.run(session, session, evidence, lambda *args: records.append(args), session.password_unlock)
        except RuntimeError as caught:
            error = caught
        written = json.loads(Path(evidence, "notify-settings.json").read_text())
    return records, written, error


class Drive(unittest.TestCase):
    def fails(self, fault, *expected):
        session = Session(fault)
        records, written, error = drive(session)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-SETTINGS", False)], records)
        for text in expected:
            self.assertIn(text, records[0][2])
        self.assertEqual(session.stopped, 1)
        self.assertEqual((session.locked, session.mode, session.menu), (False, 0, False))
        return session, written, error

    def test_switches_the_shell_obeys_pass_and_leave_the_session_as_it_was(self):
        session = Session()
        records, written, error = drive(session)
        self.assertIsNone(error)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-SETTINGS", True)], records)
        self.assertEqual(gate.problems(written), [])
        self.assertIn(("tab",), session.inputs)
        self.assertEqual((session.stopped, session.settings, session.locked, session.menu), (1, False, False, False))
        self.assertEqual((session.lock_all, session.unlocks), ("true", 4))

    def test_settings_late_on_the_accessibility_bus_is_waited_for(self):
        session = Session("registers-late")
        records, _, error = drive(session)
        self.assertIsNone(error)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-SETTINGS", True)], records)

    def test_settings_never_on_the_accessibility_bus_fails_with_the_probes_error(self):
        session, _, _ = self.fails("never-registers", "accessibility root is not unique")
        self.assertGreater(session.tree_reads, 1)

    def test_any_other_tree_read_error_fails_at_once(self):
        session, _, _ = self.fails("settings-exits", "0 Settings processes, not one")
        self.assertEqual(session.tree_reads, 1)

    def test_a_row_that_opens_no_page_fails(self):
        self.fails("row-dead", "did not open")

    def test_an_ambiguous_switch_fails_and_keeps_the_tree_it_was_read_from(self):
        session, report, _ = self.fails("switch-twice", "2 switches are called 'Show in notifications list'")
        self.assertEqual(report["failed_tree"], session.settings_nodes())

    def test_a_switch_that_stores_nothing_or_another_apps_key_fails(self):
        self.fails("switch-dead", "never stored enable=false")
        self.fails("wrong-app", "never stored enable=false")

    def test_a_row_tab_never_reaches_fails(self):
        self.fails("tab-stuck", "Tab never brought")

    def test_a_shell_that_ignores_the_notifications_switch_fails(self):
        self.fails("disable-ignored", "removed: the date menu lists the first", "showed a banner")

    def test_a_listed_card_that_stays_fails(self):
        self.fails("card-stays", "removed: the date menu lists the first")

    def test_a_sound_switch_that_stores_nothing_or_drops_the_banner_fails(self):
        self.fails("sound-dead", "never stored enable-sound-alerts=false")
        self.fails("sound-silences-banner", "no banner for the sound notification")

    def test_a_show_content_switch_that_stores_nothing_or_changes_no_banner_fails(self):
        self.fails("content-dead", "never stored force-expanded=true")
        self.fails("content-ignored", "did not open expanded")
        self.fails("control-expanded", "control app's banner opened expanded")

    def test_a_do_not_disturb_switch_that_stores_nothing_or_holds_nothing_back_fails(self):
        self.fails("dnd-dead", "never stored show-banners=false")
        self.fails("dnd-ignored", "dnd: the app showed a banner")
        self.fails("dnd-drops", "dnd: the date menu does not list")
        self.fails("dnd-stuck", "no banner for the dnd-off notification")

    def test_a_page_that_never_goes_back_fails(self):
        self.fails("back-dead", "did not go back")

    def test_a_shell_that_ignores_show_banners_fails(self):
        self.fails("banners-ignored", "quiet: the app showed a banner")

    def test_a_shell_that_ignores_the_lock_screen_switch_fails(self):
        self.fails("lock-ignored", "is in the accessible tree")

    def test_a_lock_screen_content_switch_that_stores_nothing_fails(self):
        self.fails("details-dead", "never stored details-in-lock-screen=true")

    def test_a_shell_that_ignores_details_in_lock_screen_fails(self):
        self.fails("details-ignored", "locked-content: the app's title and body are not")
        self.fails("details-always", "locked-content: ", "of the control app is in the accessible tree")

    def test_a_global_lock_screen_switch_that_stores_nothing_fails(self):
        self.fails("lock-all-dead", "never stored show-in-lock-screen=false")

    def test_a_shell_that_ignores_the_global_lock_screen_key_fails(self):
        self.fails("lock-all-ignored", "locked-all: ", "is in the accessible tree")

    def test_an_absent_lock_screen_proves_no_absence(self):
        self.fails("no-frame", "locked-all: the lock screen showed nothing")

    def test_the_apps_name_in_a_hidden_node_fails(self):
        self.fails("hidden-node", "is in the accessible tree")

    def test_a_partial_tree_proves_no_absence(self):
        self.fails("partial-tree", "could not be read")

    def test_a_session_that_never_locks_fails(self):
        self.fails("no-lock", "never locked")

    def test_fixtures_that_never_start_are_still_retired(self):
        self.fails("start-fails", "no schema")

    def test_a_cleanup_failure_is_recorded_then_raises(self):
        for fault, text in (("cleanup-fails", "gsettings"), ("close-fails", "not closed")):
            _, _, error = self.fails(fault, "not restored")
            self.assertIn(text, str(error))


class Problems(unittest.TestCase):
    """What the recorded evidence alone must refuse."""

    def test_missing_evidence_fails(self):
        _, report, _ = drive(Session())
        self.assertEqual({"sound", "content", "content-control", "dnd", "dnd-off"} - set(report["trees"]), set())
        for step, key, wrong in (("sound-off", "enable-sound-alerts", "true"),
                                 ("content-on", "force-expanded", "false"), ("dnd-on", "show-banners", "true")):
            broken = copy.deepcopy(report)
            stored = broken["written"][step]
            stored["global" if step == "dnd-on" else "plain"][key] = wrong
            self.assertIn(f"{step}: ", "; ".join(gate.problems(broken)))
        for field in ("trees", "watched", "written", "handled"):
            for name in report[field]:
                broken = copy.deepcopy(report)
                del broken[field][name]
                self.assertTrue(gate.problems(broken), (field, name))
        self.assertTrue(gate.problems({**report, "stop": None}))
        broken = copy.deepcopy(report)
        broken["handled"]["locked-all"] = [1]
        self.assertIn("locked-all: ", "; ".join(gate.problems(broken)))


class Rows(unittest.TestCase):
    def test_a_switch_is_told_by_its_rows_subtitle_without_a_description(self):
        def node(role, name, depth):
            return {"role": role, "name": name, "depth": depth, "description": ""}
        banners, lock = gate.SWITCHES["show-banners"], gate.SWITCHES["show-in-lock-screen"]
        nodes = [node("list box", "", 2)]
        for subtitle in (banners, lock):
            nodes += [node("list item", "Show Banners", 3), node("label", subtitle, 4), node("filler", "", 4),
                      node("switch", "Show Banners", 5)]
        self.assertIs(gate.switch_row(nodes, lock), nodes[-1])
        self.assertIs(gate.switch_row(nodes, banners), nodes[4])
        self.assertIsNone(gate.switch_row(nodes, gate.SWITCHES["enable"]))

    def test_a_row_that_is_itself_a_switch_is_one_switch(self):
        # GNOME Settings 51.0 exposes AdwSwitchRow as a switch that holds its
        # labels and a second, nested switch, in a list that has no label.
        def node(role, name, depth):
            return {"role": role, "name": name, "depth": depth, "description": ""}

        def row(title, subtitle):
            return [node("switch", title, 2), node("panel", "", 3), node("panel", "", 4), node("label", title, 5),
                    *([node("label", subtitle, 5)] if subtitle else []),
                    node("panel", "", 4), node("switch", title, 5)]

        rows = [row("Notifications", gate.SWITCHES["enable"]),
                row("Sound", gate.SWITCHES["enable-sound-alerts"]),
                row(gate.DND_LABEL, None)]
        nodes = [node("list", "", 1), *rows[0], *rows[1], *rows[2]]
        for label, wanted in zip((gate.SWITCHES["enable"], gate.SWITCHES["enable-sound-alerts"], gate.DND_LABEL),
                                 rows):
            self.assertIs(gate.switch_row(nodes, label), wanted[0])
        self.assertIsNone(gate.switch_row(nodes, gate.SWITCHES["force-expanded"]))
        with self.assertRaisesRegex(gate.GateError, "2 switches are called"):
            gate.switch_row(nodes + rows[0], gate.SWITCHES["enable"])

    def test_an_adw_switch_row_is_one_switch_on_the_real_app_page(self):
        nodes = app_page()
        for subtitle in gate.SWITCHES.values():
            with self.subTest(subtitle):
                row = next(i for i, node in enumerate(nodes) if node["name"] == subtitle)
                # The row, which is a switch too, not the control inside it.
                wanted = next(node for node in reversed(nodes[:row]) if node["role"] == "switch")
                self.assertIs(gate.switch_row(nodes, subtitle), wanted)

    def test_a_second_real_row_with_the_same_subtitle_is_ambiguous(self):
        subtitle = gate.SWITCHES["enable"]
        with self.assertRaisesRegex(gate.GateError, f"2 switches are called '{subtitle}'"):
            gate.switch_row(app_page() + app_page()[1:], subtitle)


def app_page():
    """The switch lists of GNOME Settings 51.0's page of an app, trimmed from
    the failed_tree of marlin-vm run 51774460971: each AdwSwitchRow is a
    `switch` holding its two labels and, beside them, the `switch` control."""
    def node(role, name, depth):
        return {"role": role, "name": name, "depth": depth, "description": ""}
    groups = ((("Notifications", "enable"), ("Sound", "enable-sound-alerts")),
              (("Show Banners", "show-banners"), ("Show Content", "force-expanded")),
              (("Show Banners", "show-in-lock-screen"), ("Show Content", "details-in-lock-screen")))
    nodes = []
    for rows in groups:
        nodes.append(node("list", "", 0))
        for title, key in rows:
            subtitle = gate.SWITCHES[key]
            nodes += [node("switch", title, 1), node("panel", "", 2), node("panel", "", 3),
                      node("label", title, 4), node("label", subtitle, 4), node("panel", "", 3),
                      node("switch", title, 4)]
    return nodes


class Guest(app_tests.Guest):
    """gates-notify-panel on real files; V-NOTIFY-APP's cases run again on the
    same probe."""

    def panel(self, operation, *arguments):
        return self.guest.notify_panel(operation, app_tests.KEY, *arguments)

    def test_the_two_apps_are_read_and_everything_goes_back(self):
        self.assertEqual(set(self.panel("start")["names"]), {"plain", "control"})
        for role in ("plain", "control"):  # or the app grid holds its name
            entry = self.guest.APPS_DIR / f"tuna-vm-gates-{app_tests.KEY}-panel-{role}.desktop"
            self.assertIn("NoDisplay=true", entry.read_text())
        observed = self.panel("observe")
        self.assertEqual(set(observed["settings"]["plain"]), set(KEYS))
        self.assertEqual(set(observed["global"]), {"show-banners", "show-in-lock-screen"})
        # As the panel's switches leave them: `stop` puts the user's values back.
        for name in ("show-banners", "show-in-lock-screen"):
            self.guest.call_user("gsettings", "set", "org.gnome.desktop.notifications", name, "false")
        opened = []
        self.guest.start_settings = lambda key, panel: opened.append(panel) or {"pid": 7}
        self.guest.settings_pid = lambda: 7
        self.guest.scene = lambda: {"focused": None}
        self.guest.owned_processes = lambda name: []
        self.guest.terminate = lambda pids, what: pids
        real = self.guest.call_user
        self.guest.call_user = lambda *command, **options: json.dumps({"nodes": [1]}) \
            if "--a11y-dump-all" in command else real(*command, **options)
        self.panel("settings")
        self.assertEqual(opened, ["notifications"])
        self.assertEqual(self.panel("tree"), {"nodes": [1], "scene": {"focused": None}})
        self.assertEqual(self.panel("close"), {"closed": []})
        ident = self.panel("send", "plain", "title", "body", "normal")["id"]
        self.assertEqual(self.panel("clear"), {"closed": 1})
        self.assertEqual(self.calls[-1][-1], str(ident))
        self.assertIn("org.freedesktop.Notifications.CloseNotification", self.calls[-1])
        self.assertEqual(self.panel("stop"), {"restored": True, "errors": []})
        self.assertEqual(self.settings, self.original)

    def test_the_tree_read_reports_the_inner_dumps_own_error(self):
        self.panel("start")
        self.guest.settings_pid = lambda: 7
        self.guest.scene = lambda: {"focused": None}
        error = "RuntimeError: the application's accessibility root is not unique"
        real = self.guest.call_user
        self.guest.call_user = lambda *command, **options: json.dumps({"gates_error": error}) \
            if "--a11y-dump-all" in command else real(*command, **options)
        with self.assertRaisesRegex(RuntimeError, "accessibility root is not unique"):
            self.panel("tree")

    def test_settings_is_only_for_this_gates_started_fixtures(self):
        with self.assertRaises(RuntimeError):
            self.panel("settings")
        with self.assertRaises(ValueError):
            self.guest.notify_app("settings", app_tests.KEY)

    def test_the_probe_dispatches_the_panel_action(self):
        source = (ROOT / "packaging/marlin/vm-lane/tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-notify-panel"', source)


class Lane(unittest.TestCase):
    def test_the_boot_runs_it_after_the_sound_gate_fails_it_unreached_and_ci_runs_these_tests(self):
        lane = (ROOT / "scripts/tuna-vm-lane").read_text()
        body = next(n for n in ast.parse(lane).body
                    if isinstance(n, ast.FunctionDef) and n.name == "run_lifecycle").body
        calls = [ast.unparse(n) for n in body if isinstance(n, ast.Expr)]
        at = calls.index("prove_notify_sound(qmp, agent, evidence, record, password_unlock)")
        self.assertEqual(calls[at + 1], "prove_notify_settings(qmp, agent, evidence, record, password_unlock)")
        self.assertRegex(lane, r"from vm_notify_settings import GATE as NOTIFY_SETTINGS_GATE\n\s+"
                               r"results\.setdefault\(NOTIFY_SETTINGS_GATE, \(False,")
        self.assertIn("python3 scripts/tests/test_vm_notify_settings.py",
                      (ROOT / ".github/workflows/ci.yml").read_text())


if __name__ == "__main__":
    unittest.main()
