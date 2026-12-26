"""V-NOTIFY-PERSIST's judgement and drive against a scripted session that
reboots, and the guest probe's gates-notify-persist fixtures; no VM."""
import copy
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
sys.path.insert(0, str(ROOT / "scripts/tests"))
import test_vm_notify_app as app_tests
import vm_notify_app as app
import vm_notify_lock as lock
import vm_notify_persist as gate


class Session(app_tests.Session):
    """V-NOTIFY-APP's scripted session, whose fixtures outlive a reboot."""

    def __init__(self, fault=None):
        super().__init__(fault)
        self.boot, self.started, self.operations = 1, False, []

    def reboot(self):
        if self.fault != "same-boot":
            self.boot += 1
        self.queue, self.menu = [], False

    def keys(self, *keys):
        if keys == ("meta_l", "l"):
            self.inputs.append(keys)
            self.locked = self.fault != "never-locks"
        else:
            super().keys(*keys)

    def lock_tree(self, whole):
        def node(name, showing=True, toplevel="Lock Screen"):
            return {"role": "label", "name": name, "toplevel": toplevel, "depth": 3, "description": "",
                    "extents": [10, 10, 100, 8], **({"showing": showing} if whole else {})}

        def notes(role):
            return [(title, body) for r, title, body in self.sent.values() if r == role]
        plain, quiet, forced = notes("plain"), notes("quiet"), notes("forced")
        nodes = []
        if plain:
            nodes += [node(self.name("plain")), node(str(len(plain)))]
        if quiet:
            nodes.append(node(self.name("quiet")))
            if self.fault != "lock-no-details":
                nodes += [node(f"{title} {body}") for title, body in quiet]
        if self.fault == "lock-leaked-body" and plain:
            nodes.append(node(plain[0][1], showing=False))
        if self.fault == "lock-excluded-listed" and forced:
            nodes.append(node(self.name("forced")))
        if self.fault == "lock-excluded-hidden-text" and forced:
            nodes.append(node(forced[0][0], showing=False, toplevel="Date Menu"))
        lost = [{"error": "GLib.Error"}] if self.fault == "lock-partial-tree" else []
        return {"nodes": nodes, "scene": {"locked": self.locked, "layers": []},
                **({"lost": lost} if whole else {})}

    def run(self, action, *args, timeout=30):
        if action == "inventory":
            return {"state": {"locked": self.locked, "power_save_mode": self.mode, "idle_blank_alpha": 0.0}}
        if action == "unlock-session":
            self.inputs.append(("unlock-session",))
            self.locked = self.fault == "stays-locked"
            return {}
        if action.startswith("gates-a11y") and self.locked:
            if self.fault == "lock-unreadable":
                return {"gates_error": "RuntimeError: no accessibility bus"}
            return self.lock_tree(action == "gates-a11y-whole")
        if action != "gates-notify-persist":
            assert not action.startswith("gates-notify"), action
            return super().run(action, *args, timeout=timeout)
        operation = args[0]
        self.operations.append((self.boot, operation))
        if operation == "observe":
            settings = copy.deepcopy(gate.WANTED)
            if self.fault == "never-stored" or (self.fault == "key-reset" and self.boot > 1):
                settings["off"]["enable"] = "true"
            if self.boot > 1 and (self.fault or "").startswith("reset:"):
                _, role, name = self.fault.split(":")
                settings[role][name] = gate.DEFAULTS[name]
            return {"boot_id": f"boot-{self.boot}", "settings": settings}
        if operation == "clear":
            count, self.sent, self.queue = len(self.sent), {}, []
            return {"closed": count}
        if operation == "send" and self.locked:
            role, title, body, _urgency = args[2:]
            self.sent[self.next_id] = (role, title, body)
            self.next_id += 1
            return {"id": self.next_id - 1}
        if operation == "start":
            self.started = True
        result = super().run("gates-notify-app", *args, timeout=timeout)
        if operation == "stop" and result["restored"]:
            self.started = False
        return result


LOCK_FAST = {"POLL": 0, "LOCK_TIMEOUT": 0.05, "SHOW_TIMEOUT": 0.05, "WAKE_TIMEOUT": 0.05}


def drive(session):
    records = []
    with patch.multiple(app, **app_tests.FAST), patch.multiple(lock, **LOCK_FAST), \
            tempfile.TemporaryDirectory() as evidence:
        persist = gate.NotifyPersist(evidence, lambda *args: records.append(args), session)
        persist.before(session)
        session.reboot()
        persist.after(session)
        persist.finish()
        persist.finish()
        written = json.loads(Path(evidence, "notify-persist.json").read_text())
    return records, written


class Drive(unittest.TestCase):
    def fails(self, fault, *expected):
        session = Session(fault)
        records, _ = drive(session)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-PERSIST", False)], records)
        for text in expected:
            self.assertIn(text, records[0][2])
        self.assertGreaterEqual(session.stopped, 1)
        self.assertFalse(session.menu)
        return session

    def test_a_policy_that_survives_the_reboot_passes_and_is_undone(self):
        session = Session()
        records, written = drive(session)
        self.assertEqual([row[:2] for row in records], [("V-NOTIFY-PERSIST", True)], records)
        self.assertIn("boot-1 -> boot-2", records[0][2])
        self.assertEqual(gate.problems(written), [])
        self.assertEqual((session.started, session.stopped, session.sent), (False, 1, {}))
        # Nothing is written after the reboot: no second start, no enable.
        self.assertEqual({op for boot, op in session.operations if boot == 2}, {"observe", "send", "clear", "stop"})
        self.assertEqual(session.inputs[-2:], [("meta_l", "l"), ("unlock-session",)])
        self.assertFalse(session.locked)
        self.assertEqual([op for boot, op in session.operations if boot == 1], ["start", "observe"])

    def test_the_same_boot_proves_nothing(self):
        self.fails("same-boot", "boot ID did not change")

    def test_a_key_reset_by_the_reboot_fails(self):
        self.fails("key-reset", "after the restart", "'enable': 'true'")

    def test_each_lock_screen_key_reset_by_the_reboot_fails(self):
        for role, name in (("forced", "show-in-lock-screen"), ("quiet", "details-in-lock-screen"),
                           ("quiet", "enable-sound-alerts")):
            with self.subTest(name):
                self.fails(f"reset:{role}:{name}", "after the restart")

    def test_each_lock_screen_leak_or_loss_fails_and_unlocks(self):
        for fault, messages in (("lock-leaked-body", ("Pnormal body", "accessible tree", "not showing")),
                                ("lock-excluded-listed", ("App forced", "accessible tree")),
                                ("lock-excluded-hidden-text", ("Hidden title", "not showing")),
                                ("lock-no-details", ("of the app allowed details",)),
                                ("lock-partial-tree", ("could not be read",)),
                                ("lock-unreadable", ("no accessibility bus", "never read")),
                                ("never-locks", ("did not lock",))):
            with self.subTest(fault):
                session = self.fails(fault, *messages)
                self.assertFalse(session.locked)
                self.assertFalse(session.started)

    def test_a_session_that_stays_locked_fails(self):
        with patch.object(app, "RECOVER_TIMEOUT", 0.05):
            self.fails("stays-locked", "did not come back unlocked")

    def test_a_connection_lost_while_locked_is_unlocked_on_the_next(self):
        session, records = Session(), []
        real = session.run

        def poisons(action, *args, **options):
            if action.startswith("gates-a11y") and session.locked and not getattr(session, "replaced", False):
                session.poisoned = True
                raise OSError("timed out")
            return real(action, *args, **options)
        session.run = poisons
        with patch.multiple(app, **app_tests.FAST), patch.multiple(lock, **LOCK_FAST), \
                tempfile.TemporaryDirectory() as evidence:
            persist = gate.NotifyPersist(evidence, lambda *args: records.append(args), session)
            persist.before(session)
            session.reboot()
            persist.after(session)
            self.assertTrue(session.locked)
            session.poisoned, session.replaced = False, True
            persist.recover(session)
            persist.finish()
        self.assertEqual((session.locked, session.started), (False, False))
        self.assertFalse(records[0][1])

    def test_keys_never_stored_fail_and_are_undone_before_the_reboot(self):
        session = self.fails("never-stored", "before the restart")
        self.assertEqual(session.operations[-1], (1, "stop"))

    def test_a_disabled_notification_that_leaks_fails(self):
        self.fails("off-banners", "enable=false showed a banner")
        self.fails("off-listed", "accessible tree")
        self.fails("off-hidden-node", "accessible tree", "not showing")

    def test_each_lost_behaviour_fails(self):
        for fault, message in (("quiet-banners", "show-banners=false showed a banner"),
                               ("quiet-unlisted", "not listed"), ("forced-collapsed", "force-expanded"),
                               ("all-expanded", "opened expanded"), ("no-banner", "no banner"),
                               ("partial-tree", "could not be read")):
            with self.subTest(fault):
                self.fails(fault, message)

    def test_a_failed_restore_fails(self):
        self.fails("cleanup-fails", "not restored", "gsettings")

    def test_fixtures_that_never_start_are_still_retired(self):
        self.fails("start-fails", "no schema")

    def test_a_restart_that_never_happens_is_undone_and_fails(self):
        session, records = Session(), []
        with tempfile.TemporaryDirectory() as evidence:
            persist = gate.NotifyPersist(evidence, lambda *args: records.append(args), session)
            persist.before(session)
            persist.recover(session)
            persist.recover(session)
            persist.finish()
        self.assertEqual((session.started, session.stopped), (False, 1))
        self.assertFalse(records[0][1])
        self.assertIn("never observed", records[0][2])

    def test_a_gate_never_reached_touches_nothing(self):
        session, records = Session(), []
        with tempfile.TemporaryDirectory() as evidence:
            persist = gate.NotifyPersist(evidence, lambda *args: records.append(args), session)
            persist.recover(session)
            persist.after(session)
            persist.finish()
        self.assertEqual(session.operations, [])
        self.assertFalse(records[0][1])


class Guest(app_tests.Guest):
    """gates-notify-persist on real files, with gsettings and gdbus scripted."""

    def setUp(self):
        super().setUp()
        self.guest.NOTIFY_PERSIST_DIR = self.root / "var"
        self.guest.NOTIFY_PERSIST_DIR.mkdir()

    def app(self, role):
        return (f"{app_tests.SCHEMA}.application:/org/gnome/desktop/notifications/application/"
                f"tuna-vm-gates-{app_tests.KEY}-persist-{role}/")

    def call_user(self, *command, timeout=15):
        if command[:2] == ("gsettings", "get") and (command[2], command[3]) not in self.settings:
            self.calls.append(command)
            return gate.DEFAULTS.get(command[3], "''")
        return super().call_user(*command, timeout=timeout)

    def test_the_four_apps_get_their_policy_and_everything_goes_back(self):
        key = app_tests.KEY
        self.guest.notify_persist("start", key)
        # What a reboot keeps: nothing of the fixtures' record is under /run.
        self.assertEqual([p.name for p in self.guest.NOTIFY_PERSIST_DIR.iterdir()],
                         [f"tuna-vm-notify-persist-{key}.json"])
        observed = self.guest.notify_persist("observe", key)
        self.assertEqual(observed["settings"], gate.WANTED)
        # Kept off the lock screen, so its name must not label the app grid.
        entry = self.guest.APPS_DIR / f"tuna-vm-gates-{key}-persist-forced.desktop"
        self.assertIn("NoDisplay=true", entry.read_text())
        self.assertTrue(re.fullmatch(r"[0-9a-f-]{36}", observed["boot_id"]))
        for title, body in app.texts(key[:8]).values():
            self.guest.notify_persist("send", key, "off", title, body, "critical")
        for title, body in lock.texts(key[:8]).values():
            self.guest.notify_persist("send", key, "plain", title, body, "normal")
        self.assertGreater(self.guest.notify_persist("clear", key)["closed"], 0)
        self.assertEqual(self.guest.notify_persist("stop", key), {"restored": True, "errors": []})
        self.assertEqual(self.settings, self.original)
        self.assertEqual([p for p in self.root.rglob("*") if p.is_file()], [])

    def test_only_fixed_roles_and_values_are_accepted(self):
        self.guest.notify_persist("start", app_tests.KEY)
        before = len(self.calls)
        for arguments in (("enable", app_tests.KEY, "plain", "false"), ("observe", app_tests.KEY, "x")):
            with self.subTest(arguments=arguments), self.assertRaises(ValueError):
                self.guest.notify_persist(*arguments)
        with self.assertRaises(ValueError):
            self.guest.notify_app("observe", app_tests.KEY)
        self.assertEqual(len(self.calls), before)

    def test_the_probe_dispatches_the_action(self):
        source = (ROOT / "packaging/marlin/vm-lane/tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-notify-persist"', source)


class Lane(unittest.TestCase):
    def test_the_lane_fails_it_unreached_and_ci_runs_these_tests(self):
        lane = (ROOT / "scripts/tuna-vm-lane").read_text()
        self.assertRegex(lane, r"from vm_notify_persist import GATE as NOTIFY_PERSIST_GATE\n\s+"
                               r"results\.setdefault\(NOTIFY_PERSIST_GATE, \(False,")
        self.assertIn("python3 scripts/tests/test_vm_notify_persist.py", (ROOT / ".github/workflows/ci.yml").read_text())


if __name__ == "__main__":
    unittest.main()
