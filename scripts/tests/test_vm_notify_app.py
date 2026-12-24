"""V-NOTIFY-APP's judgement and drive against a scripted unlocked session, and
the guest probe's gates-notify-app fixtures; no VM."""
import ast
import copy
import importlib.machinery
import importlib.util
import json
import os
import pwd
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock
from unittest.mock import patch

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import vm_notify_app as gate

FAST = {"POLL": 0, "SETTLE": 0, "SHOW_TIMEOUT": 0.05, "GONE_TIMEOUT": 0.05, "WATCH": 0.01, "MENU_TIMEOUT": 0.05,
        "RECOVER_TIMEOUT": 0.05}


class Session:
    """An unlocked installed session: the shell's banner queue and date menu
    under each fixture app's policy. `fault` breaks one link. A banner leaves
    after it has been dumped twice."""

    def __init__(self, fault=None):
        self.fault = fault
        self.locked, self.mode, self.menu = False, 0, False
        self.inputs, self.sent, self.queue, self.dumps = [], {}, [], 0
        self.next_id, self.stopped, self.key, self.plain_enabled = 40, 0, None, True

    # QMP
    def cmd(self, command, **_):
        assert command == "input-send-event", command

    def keys(self, *keys):
        self.inputs.append(keys)
        if keys == ("meta_l", "v"):
            self.menu = self.fault != "no-menu"
        elif keys == ("esc",):
            self.menu = False
        elif keys == ("ctrl",):
            self.mode = 0

    def password_unlock(self):
        self.inputs.append(("password",))
        self.locked, self.mode = False, 0

    def name(self, role):
        return f"App {role} {self.key[:8]}"

    def banners_on(self, role):
        if role == "off":
            return self.fault in ("off-banners", "off-listed-and-banners")
        if role == "quiet":
            return self.fault == "quiet-banners"
        return not (role == "plain" and self.fault == "no-banner")

    def filed(self, role):
        if role == "off":
            return self.fault in ("off-listed", "off-listed-and-banners")
        if role == "quiet":
            return self.fault != "quiet-unlisted"
        if role == "plain" and not self.plain_enabled:
            return self.fault == "disable-ignored"
        return True

    # The guest agent
    def run(self, action, *args, timeout=30):
        if action == "inventory":
            return {"state": {"locked": self.locked, "power_save_mode": self.mode}}
        if action.startswith("gates-a11y"):
            return self.tree(action == "gates-a11y-whole")
        assert action == "gates-notify-app", action
        operation, self.key, *rest = args
        if operation == "start":
            if self.fault == "start-fails":
                return {"gates_error": "RuntimeError: no schema"}
            return {"names": {role: self.name(role) for role in gate.ROLES}}
        if operation == "send":
            role, title, body, _urgency = rest
            ident, self.next_id = self.next_id, self.next_id + 1
            self.sent[ident] = (role, title, body)
            if self.banners_on(role):
                self.queue.append(ident)
            return {"id": ident}
        if operation == "enable":
            assert rest[0] == "plain"
            self.plain_enabled = rest[1] == "true"
            return {}
        assert operation == "stop", operation
        self.stopped += 1
        if self.fault == "cleanup-fails":
            return {"restored": False, "errors": ["CalledProcessError: gsettings"]}
        self.sent, self.queue = {}, []
        return {"restored": True, "errors": []}

    def tree(self, whole):
        def node(name, toplevel, height=20, showing=True):
            return {"role": "label", "name": name, "toplevel": toplevel, "depth": 3, "description": "",
                    "extents": [10, 10, 100, height], **({"showing": showing} if whole else {})}
        nodes = []
        if self.queue and not self.menu:
            role, title, body = self.sent[self.queue[0]]
            expanded = (role == "forced" and self.fault != "forced-collapsed") or self.fault == "all-expanded"
            nodes += [node(title, "Notifications"), node(body, "Notifications", 80 if expanded else 20)]
            if expanded:
                nodes.append(node("Reply", "Notifications"))
            self.dumps += 1
            if self.dumps >= 2 and self.fault != "banner-stays":
                self.queue.pop(0)
                self.dumps = 0
        if self.menu:
            nodes.append(node("Previous month", "Top Bar"))
            newest = {}
            for role, title, body in self.sent.values():
                if self.filed(role):
                    newest[role] = (title, body)
            for title, body in newest.values():
                nodes += [node(title, "Top Bar"), node(body, "Top Bar")]
        if whole and self.fault == "off-hidden-node":
            off = [body for role, _, body in self.sent.values() if role == "off"]
            nodes += [node(body, "Date Menu", showing=False) for body in off]
        lost = [{"error": "GLib.Error"}] if self.fault == "partial-tree" else []
        return {"nodes": nodes, "scene": {"locked": self.locked, "layers": []},
                **({"lost": lost} if whole else {})}


def drive(session):
    records, error = [], None
    with patch.multiple(gate, **FAST), tempfile.TemporaryDirectory() as evidence:
        try:
            gate.run(session, session, evidence, lambda *args: records.append(args), session.password_unlock)
        except RuntimeError as caught:
            error = caught
        written = json.loads(Path(evidence, "notify-app.json").read_text())
    return records, written, error


class Drive(unittest.TestCase):
    def fails(self, fault, *expected):
        session = Session(fault)
        records, written, error = drive(session)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-APP", False)], records)
        for text in expected:
            self.assertIn(text, records[0][2])
        self.assertEqual(session.stopped, 1)
        self.assertEqual((session.locked, session.mode, session.menu), (False, 0, False))
        return session, written, error

    def test_a_policy_that_holds_passes_and_leaves_the_session_as_it_was(self):
        session = Session()
        records, written, error = drive(session)
        self.assertIsNone(error)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-APP", True)], records)
        self.assertEqual(gate.problems(written), [])
        self.assertEqual(session.inputs, [("meta_l", "v"), ("esc",)])
        self.assertEqual((session.stopped, session.sent, session.menu), (1, {}, False))

    def test_no_banner_for_the_default_app_fails(self):
        self.fails("no-banner", "no banner")

    def test_a_quiet_app_that_banners_fails(self):
        self.fails("quiet-banners", "show-banners=false showed a banner")

    def test_a_quiet_app_missing_from_the_date_menu_fails(self):
        self.fails("quiet-unlisted", "not listed")

    def test_a_disabled_app_that_banners_or_lists_fails(self):
        self.fails("off-banners", "enable=false showed a banner")
        self.fails("off-listed", "enable=false app's", "accessible tree")

    def test_a_disabled_apps_text_in_a_hidden_node_fails(self):
        self.fails("off-hidden-node", "accessible tree", "not showing")

    def test_a_partial_tree_proves_no_absence(self):
        self.fails("partial-tree", "could not be read")

    def test_a_forced_app_that_opens_collapsed_fails(self):
        self.fails("forced-collapsed", "force-expanded")

    def test_a_default_app_that_opens_expanded_fails(self):
        self.fails("all-expanded", "default app's banner opened expanded")

    def test_a_disable_that_leaves_the_notification_listed_fails(self):
        self.fails("disable-ignored", "still listed")

    def test_a_banner_that_never_leaves_fails(self):
        self.fails("banner-stays", "never left")

    def test_a_date_menu_that_never_opens_fails(self):
        self.fails("no-menu", "date menu")

    def test_fixtures_that_never_start_are_still_retired(self):
        self.fails("start-fails", "no schema")

    def test_a_cleanup_failure_is_recorded_then_raises(self):
        _, _, error = self.fails("cleanup-fails", "not restored")
        self.assertIn("gsettings", str(error))

    def test_a_session_left_locked_is_unlocked(self):
        session = Session()
        real = session.run

        def locks(action, *args, **options):
            if args[:1] == ("stop",):
                session.locked = True
            return real(action, *args, **options)
        session.run = locks
        _, _, error = drive(session)
        self.assertIsNone(error)
        self.assertIn(("password",), session.inputs)


class Texts(unittest.TestCase):
    def test_no_text_holds_another_and_the_guest_accepts_each(self):
        guest = load_guest()
        sent = gate.texts(KEY[:8])
        flat = [text for pair in sent.values() for text in pair]
        self.assertEqual([(a, b) for a in flat for b in flat if a != b and a in b], [])
        for title, body in sent.values():
            self.assertTrue(guest.TEXT.fullmatch(title) and guest.NOTIFY_APP_BODY.fullmatch(body), (title, body))


class Problems(unittest.TestCase):
    """What the recorded evidence alone must refuse."""

    @classmethod
    def setUpClass(cls):
        _, cls.report, _ = drive(Session())

    def judged(self, change):
        report = copy.deepcopy(self.report)
        change(report)
        return gate.problems(report)

    def test_missing_evidence_fails(self):
        for stage in gate.STAGES:
            self.assertTrue(self.judged(lambda r, s=stage: r["trees"].pop(s)), stage)
        for role in ("quiet", "off"):
            self.assertTrue(self.judged(lambda r, s=role: r["watched"].pop(s)), role)
        self.assertTrue(self.judged(lambda r: r.update(stop=None)))

    def test_a_watch_that_ended_before_the_control_left_proves_nothing(self):
        def short(report):
            control = report["texts"]["control-quiet"][0]
            report["watched"]["quiet"] = [[control]]
        self.assertIn("proves nothing", " ".join(self.judged(short)))


def load_guest():
    path = ROOT / "packaging/marlin/vm-lane/tuna-vm-desktop-gates"
    loader = importlib.machinery.SourceFileLoader("tuna_vm_desktop_gates_notify_app", str(path))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    with mock.patch.object(pwd, "getpwnam", return_value=pwd.getpwuid(os.getuid())):
        loader.exec_module(module)
    return module


KEY = "0123456789abcdef"
SCHEMA = "org.gnome.desktop.notifications"


class Guest(unittest.TestCase):
    """gates-notify-app on real files, with gsettings and gdbus scripted."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.guest, self.root = load_guest(), Path(temporary.name)
        self.guest.APPS_DIR = self.root / "applications"
        self.guest.NOTIFY_LOCK_RUN = self.root
        self.settings = {(SCHEMA, "show-banners"): "false", (SCHEMA, "show-in-lock-screen"): "true",
                         (SCHEMA, "application-children"): "['firefox']"}
        self.original, self.calls = dict(self.settings), []
        self.guest.call_user = self.call_user

    def call_user(self, *command, timeout=15):
        self.calls.append(command)
        if command[0] == "gdbus":
            return f"(uint32 {len(self.calls)},)" if "org.freedesktop.Notifications.Notify" in command else "()"
        operation, schema, *rest = command[1:]
        if operation == "get":
            return self.settings.get((schema, rest[0]), "''")
        if operation == "set":
            self.settings[schema, rest[0]] = rest[1]
        elif operation == "reset-recursively":
            self.settings = {k: v for k, v in self.settings.items() if k[0] != schema}
        return ""

    def app(self, role):
        return f"{SCHEMA}.application:/org/gnome/desktop/notifications/application/tuna-vm-gates-{KEY}-app-{role}/"

    def test_the_four_apps_get_their_policy_and_everything_goes_back(self):
        names = self.guest.notify_app("start", KEY)["names"]
        self.assertEqual(set(names), set(gate.ROLES))
        self.assertEqual({k: v for k, v in self.settings.items() if "application:" in k[0]},
                         {(self.app("quiet"), "show-banners"): "false", (self.app("off"), "enable"): "false",
                          (self.app("forced"), "force-expanded"): "true"})
        self.assertEqual(self.settings[SCHEMA, "show-banners"], "true")
        for role in names:
            entry = (self.guest.APPS_DIR / f"tuna-vm-gates-{KEY}-app-{role}.desktop").read_text()
            self.assertEqual("NoDisplay=true" in entry, role == "off")
        for title, body in gate.texts(KEY[:8]).values():
            ident = self.guest.notify_app("send", KEY, "forced", title, body, "normal")["id"]
            self.assertIn("['reply', 'Reply']", self.calls[-1])
        self.guest.notify_app("enable", KEY, "plain", "false")
        self.assertEqual(self.settings[self.app("plain"), "enable"], "false")
        self.assertEqual(self.guest.notify_app("stop", KEY), {"restored": True, "errors": []})
        self.assertEqual(self.settings, self.original)
        self.assertIn(str(ident), [c[-1] for c in self.calls if "org.freedesktop.Notifications.CloseNotification" in c])
        self.assertEqual([p for p in self.root.rglob("*") if p.is_file()], [])

    def test_only_fixed_roles_and_values_are_accepted(self):
        self.guest.notify_app("start", KEY)
        before = len(self.calls)
        for arguments in (("enable", KEY, "off", "true"), ("enable", KEY, "plain", "yes"), ("details", KEY, "true"),
                          ("send", KEY, "private", "t", "b", "normal"), ("send", KEY, "plain", "t", "<b>", "normal")):
            with self.subTest(arguments=arguments), self.assertRaises(ValueError):
                self.guest.notify_app(*arguments)
        self.assertEqual(len(self.calls), before)

    def test_the_probe_dispatches_the_action(self):
        source = (ROOT / "packaging/marlin/vm-lane/tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-notify-app"', source)


class Lane(unittest.TestCase):
    def test_the_boot_runs_it_after_the_lock_gate_fails_it_unreached_and_ci_runs_these_tests(self):
        lane = (ROOT / "scripts/tuna-vm-lane").read_text()
        body = next(n for n in ast.parse(lane).body
                    if isinstance(n, ast.FunctionDef) and n.name == "run_lifecycle").body
        calls = [ast.unparse(n) for n in body if isinstance(n, ast.Expr)]
        at = calls.index("prove_notify_lock(qmp, agent, evidence, record, password_unlock, frame)")
        self.assertEqual(calls[at + 1], "prove_notify_app(qmp, agent, evidence, record, password_unlock)")
        self.assertRegex(lane, r"from vm_notify_app import GATE as NOTIFY_APP_GATE\n\s+"
                               r"results\.setdefault\(NOTIFY_APP_GATE, \(False,")
        self.assertIn("python3 scripts/tests/test_vm_notify_app.py", (ROOT / ".github/workflows/ci.yml").read_text())


if __name__ == "__main__":
    unittest.main()
