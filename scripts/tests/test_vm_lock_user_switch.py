"""V-LOCK-USER-SWITCH's judgement, its drive against a scripted seat, and the
guest operations that observe and restore it; no VM."""
import ast
import copy
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import vm_lock_user_switch as gate

GUEST = ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
FOCUS = ROOT / "packaging/marlin/vm-lane/tuna-vm-shell-focus"
LANE = ROOT / "scripts/tuna-vm-lane"
FAST = {"SWITCH_TIMEOUT": 0.05, "GREETER_TIMEOUT": 0.05, "ASK_TIMEOUT": 0.05, "RETURN_TIMEOUT": 0.05,
        "HOLD": 0.03, "MIN_HOLD": 0.02, "RECOVER_TIMEOUT": 0.1, "POLL": 0.002, "KEY_GAP": 0}
COMPOSITOR = [{"pid": 1200, "start_ticks": 55}]


class Seat:
    """A seat where Switch User… locks the session and shows GDM, and GDM's
    password for the same user returns to it, plus the faults to catch."""

    def __init__(self, fault=None):
        self.fault = fault
        self.active, self.locked, self.greeter = "2", False, False
        self.page, self.page_user, self.cursor = None, None, 0
        self.channel, self.reauthenticated, self.questions, self.answers = None, 0, 0, 0
        self.failures, self.text, self.typed, self.keyed, self.actions = 0, "", [], [], []
        self.sessions, self.compositors = ["2"], copy.deepcopy(COMPOSITOR)
        self.users = ["tuna-zz-switch", "tuna-test"]
        self.fixture = self.started = False
        self.menu, self.pending, self.reauthentication_lag = False, 0, 0

    def open_row(self):
        self.keyed.append("Switch User…")
        self.menu = True
        if self.fault == "no-row":
            raise RuntimeError("bounded physical Tab did not focus Switch User…")
        self.menu = False
        # The row only sends the lock command; the lock and the login window
        # show a few polls later.
        if self.fault in ("slow-lock", "slow-greeter"):
            self.pending, self.locked = 3, self.fault == "slow-greeter"
            return
        self.locked = self.fault not in ("not-locked", "late-lock")
        if self.fault == "late-lock":
            self.pending = 1
        self.show_greeter()

    def show_greeter(self):
        if self.fault != "no-greeter":
            self.active, self.greeter, self.page = "c3", True, "users"

    def keys(self, *keys):
        self.keyed.append(keys)
        if keys == ("down",):
            self.cursor += 1
        elif keys == ("esc",) and not self.greeter:
            self.menu = False
        elif keys == ("esc",):
            self.page, self.page_user, self.cursor = "users", None, 0
        elif keys == ("ret",) and self.greeter and self.page == "users":
            self.page, self.page_user = "prompt", self.users[self.cursor]
            self.channel = "greeter" if self.fault == "fresh-login-channel" else "reauthentication"
            self.questions += self.fault != "no-question"
        elif keys == ("ret",) and self.greeter:
            self.answer()

    def type_text(self, text):
        self.typed.append(text)
        self.text = text

    def answer(self):
        self.answers += 1
        if self.text != "tuna":
            if self.fault != "wrong-not-counted":
                self.failures += 1
            if self.fault == "wrong-unlocks":
                self.locked = False
            self.questions += 1
            return
        self.reauthenticated += self.fault != "not-reauthenticated"
        if self.fault == "late-reauthenticated-trace":
            self.reauthentication_lag = 3
        if self.fault == "right-refused":
            return
        self.greeter, self.active, self.failures = False, "2", 0
        self.locked = self.fault == "stays-locked"
        if self.fault == "second-session":
            self.sessions.append("5")
        if self.fault == "new-compositor":
            self.compositors = [{"pid": 3000, "start_ticks": 99}]

    def password_unlock(self):
        self.typed.append("clock")
        if self.active == "2" and self.fault != "never-unlocks":
            self.locked = False

    def observe(self):
        value = self.snapshot()
        # The journal can trail what logind and faillock already say.
        if self.reauthentication_lag:
            self.reauthentication_lag -= 1
            value["greeter"]["reauthenticated"] = 0
        if self.pending:
            self.pending -= 1
            if not self.pending:
                self.locked = True
                if self.fault != "late-lock":
                    self.show_greeter()
        return value

    def snapshot(self):
        hint = "yes" if self.locked else "no"
        if self.fault == "no-locked-hint":
            hint = "no"
        greeter_active = self.greeter and self.active == "c3"
        return {"sessions": [{"id": each, "locked_hint": hint, "active": each == self.active}
                             for each in self.sessions],
                "seat_active": {"id": self.active, "class": "greeter" if greeter_active else "user",
                                "service": "gdm-launch-environment" if greeter_active else "gdm-password"},
                "compositors": copy.deepcopy(self.compositors), "locked": self.locked, "power_save_mode": 0,
                "greeter": {"page": self.page if greeter_active else None,
                            "page_user": self.page_user if greeter_active else None,
                            "users": self.users if greeter_active else [], "channel": self.channel,
                            "reauthenticated": self.reauthenticated, "questions": self.questions,
                            "answers": self.answers},
                "failures": self.failures}

    def run(self, action, *arguments, timeout=30):
        self.actions.append((action, *arguments))
        if action == "gates-switch-user-fixture":
            self.fixture = arguments == ("start",)
            if self.fault == "fixture-stays" and arguments == ("stop",):
                return {"exists": True, "has_multiple_users": True}
            return {"exists": self.fixture, "has_multiple_users": self.fixture}
        if action == "userswitch-start":
            if self.fault == "start-fails":
                return {"fixture_error": "RuntimeError: expected one session"}
            self.started = True
            return self.observe()
        if action == "userswitch-observe":
            return self.observe()
        if action == "userswitch-activate":
            self.active = "2"
            return {"activated": "2"}
        if action == "unlock-session":
            self.locked = False
            return {"requested": action}
        assert action == "userswitch-stop", action
        if self.fault == "stop-times-out":
            raise TimeoutError("guest agent")
        self.failures, self.greeter = 0, False
        return {"restored": self.fault != "not-restored", "errors": ["a greeter remains"]
                if self.fault == "not-restored" else [], "failures": 0}


def drive(seat):
    records, error = [], None
    with tempfile.TemporaryDirectory() as evidence, patch.multiple(gate, **FAST):
        try:
            gate.run(seat, seat, evidence, lambda *args: records.append(args), seat.open_row, seat.password_unlock)
        except RuntimeError as caught:
            error = caught
        text = Path(evidence, "lock-user-switch.json").read_text()
    return records, text, error


class Drive(unittest.TestCase):
    def fails(self, fault, text):
        seat = Seat(fault)
        records, written, error = drive(seat)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, False)], fault)
        self.assertIn(text, records[0][2])
        self.assertIn(("gates-switch-user-fixture", "stop"), seat.actions)
        return seat, json.loads(written), error

    def test_switching_back_needs_the_password_and_returns_the_same_session(self):
        seat = Seat()
        records, written, error = drive(seat)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, True)], records)
        self.assertIsNone(error)
        self.assertEqual(seat.typed, ["wrongpass", "tuna"])
        self.assertEqual((seat.active, seat.locked, seat.failures, seat.fixture), ("2", False, 0, False))
        self.assertIn(("down",), seat.keyed, "the first user is chosen wherever GDM lists them")
        self.assertNotIn("wrongpass", written)
        self.assertNotIn('"tuna"', written, "no password is ever written")
        self.assertNotIn(("userswitch-activate",), seat.actions)
        self.assertNotIn(("esc",), seat.keyed)

    def test_a_healthy_switch_that_shows_late_holds(self):
        for fault in ("slow-lock", "slow-greeter", "late-reauthenticated-trace"):
            with self.subTest(fault):
                records, _, error = drive(Seat(fault))
                self.assertEqual([row[:2] for row in records], [(gate.GATE, True)], records)
                self.assertIsNone(error)

    def test_a_failed_run_closes_the_menu_it_left_open(self):
        seat, _, error = self.fails("no-row", "did not focus")
        self.assertIsNone(error)
        self.assertEqual(seat.keyed, ["Switch User…", ("esc",)])
        self.assertFalse(seat.menu)

    def test_each_fault_fails_and_the_seat_is_restored(self):
        for fault, text in (
                ("no-row", "did not focus"), ("not-locked", "was active while the first session was not locked"),
                ("late-lock", "was active while the first session was not locked"),
                ("no-greeter", "behind GDM's login window"),
                ("no-locked-hint", "was active while the first session was not locked"),
                ("fresh-login-channel", "re-authentication"), ("no-question", "never asked for the password"),
                ("wrong-not-counted", "did not refuse"), ("wrong-unlocks", "did not stay locked"),
                ("right-refused", "did not bring back"), ("stays-locked", "did not bring back"),
                ("not-reauthenticated", "never verified"), ("second-session", "one session"),
                ("new-compositor", "same compositor")):
            with self.subTest(fault):
                seat, _, error = self.fails(fault, text)
                self.assertIsNone(error)
                self.assertEqual((seat.active, seat.locked, seat.fixture, seat.failures), ("2", False, False, 0))
                self.assertLessEqual(seat.typed.count("wrongpass"), 1)

    def test_a_start_that_fails_changes_nothing(self):
        seat, _, error = self.fails("start-fails", "expected one session")
        self.assertIsNone(error)
        self.assertEqual((seat.keyed, seat.typed), ([], []))
        self.assertNotIn(("userswitch-stop",), seat.actions)

    def test_an_unrestored_guest_fails_and_stops_the_tour(self):
        for fault, text in (("not-restored", "a greeter remains"), ("stop-times-out", "TimeoutError"),
                            ("fixture-stays", "second account")):
            with self.subTest(fault):
                _, _, error = self.fails(fault, text)
                self.assertIn(text, str(error))

    def test_a_session_that_stays_locked_is_force_unlocked_and_fails(self):
        seat = Seat("never-unlocks")
        seat.answer = lambda: None
        records, _written, error = drive(seat)
        self.assertFalse(records[0][1])
        self.assertIsNone(error)
        self.assertIn(("unlock-session",), seat.actions)
        self.assertIn(("userswitch-activate",), seat.actions)
        self.assertFalse(seat.locked)


class Problems(unittest.TestCase):
    def setUp(self):
        self.report = json.loads(drive(Seat())[1])
        minimum = patch.object(gate, "MIN_HOLD", FAST["MIN_HOLD"])
        minimum.start()
        self.addCleanup(minimum.stop)

    def test_the_good_record_holds(self):
        self.assertEqual(gate.problems(self.report), [])

    def test_missing_and_malformed_observations_never_pass(self):
        for step in gate.STEPS:
            samples = [value for value in self.report["samples"] if value["step"] != step]
            self.assertTrue(gate.problems(self.report | {"samples": samples}), step)
        for key in ("start", "samples", "inputs", "stop", "fixture"):
            for value in (None, {}, "x", []):
                with self.subTest(key=key, value=value):
                    self.assertTrue(gate.problems(self.report | {key: value}))
            self.assertTrue(gate.problems({name: self.report[name] for name in self.report if name != key}))

    def test_one_open_sample_while_switched_away_fails(self):
        for step in ("switched", "prompt", "refused"):
            for change in ({"locked": False}, {"sessions": [{"id": "2", "locked_hint": "no", "active": False}]}):
                with self.subTest(step=step, change=change):
                    report = copy.deepcopy(self.report)
                    next(value for value in report["samples"] if value["step"] == step).update(change)
                    self.assertIn(f"{step}: the first session did not stay locked", "; ".join(gate.problems(report)))

    def test_one_open_sample_behind_the_login_window_fails_while_switching(self):
        greeter = {"id": "c3", "class": "greeter", "service": "gdm-launch-environment"}
        for change in ({"locked": False}, {"sessions": [{"id": "2", "locked_hint": "no", "active": False}]}):
            with self.subTest(change=change):
                report = copy.deepcopy(self.report)
                sample = next(value for value in report["samples"] if value["step"] == "switching")
                sample.update(change | {"seat_active": greeter})
                self.assertIn("was active while the first session was not locked", "; ".join(gate.problems(report)))

    def test_a_verification_while_switching_fails(self):
        next(value for value in self.report["samples"]
             if value["step"] == "switching")["greeter"]["reauthenticated"] = 1
        self.assertIn("switching: GDM's login window verified", "; ".join(gate.problems(self.report)))

    def test_a_forced_recovery_fails(self):
        self.report["stop"]["forced"] = ["activate"]
        self.assertIn("only the cleanup", "; ".join(gate.problems(self.report)))


def guest_body(functions, constants=()):
    body = [node for node in ast.parse(GUEST.read_text()).body
            if getattr(node, "name", None) in functions
            or isinstance(node, ast.Assign) and getattr(node.targets[0], "id", None) in constants]
    assert len(body) == len(functions) + len(constants), [getattr(n, "name", None) for n in body]
    return compile(ast.Module(body=body, type_ignores=[]), str(GUEST), "exec")


class Guest(unittest.TestCase):
    """The guest operations with logind, the journal and faillock scripted."""

    FUNCTIONS = ("userswitch_session", "userswitch_sessions", "userswitch_compositors", "userswitch_greeter", "userswitch_observe",
                 "userswitch_start", "userswitch_activate", "userswitch_stop", "greeter_process")

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        for pid, ppid in (("1200", 1), ("1300", 1200)):
            process = root / "proc" / pid
            process.mkdir(parents=True)
            (process / "stat").write_text(f"{pid} (tuna-compositor) S {ppid} " + " ".join(map(str, range(5, 60))))
            (process / "cmdline").write_bytes(b"/usr/bin/tuna-compositor\0")
            (process / "cgroup").write_text("0::/a.scope\n")
        (root / "state.json").write_text('{"locked": true, "power_save_mode": 0}')
        self.state = root / "userswitch.json"
        self.sessions = {"2": {"User": str(os.getuid()), "Class": "user", "Service": "gdm-password",
                               "Active": "no", "LockedHint": "yes"},
                         "c3": {"User": "600", "Class": "greeter", "Service": "gdm-launch-environment",
                                "Active": "yes", "LockedHint": "no"}}
        self.active, self.failures, self.calls = "c3", 0, []
        self.lines = ["tuna-greeter: greeter users names=tuna-test,tuna-zz-switch",
                      "tuna-greeter: greeter page users",
                      "tuna-greeter: greeter page prompt user=tuna-test",
                      "tuna-greeter: greeter verifier user=tuna-test channel=reauthentication",
                      "tuna-greeter: auth query service=password step=1 secret=true question=Password",
                      "tuna-greeter: greeter answer service=gdm-password",
                      "tuna-greeter: greeter reauthenticated user=tuna-test"]
        proc = lambda path: root / path.lstrip("/") if path.startswith("/proc/") else pathlib.Path(path)
        self.scope = {
            "pathlib": SimpleNamespace(Path=proc), "json": json, "call": self.call,
            "subprocess": subprocess, "time": SimpleNamespace(time=lambda: 1700.5, monotonic=lambda: 0.0,
                                                              sleep=lambda _seconds: None),
            "OWNER": SimpleNamespace(pw_name="tuna-test", pw_uid=os.getuid()), "STATE": root / "state.json",
            "USERSWITCH_STATE": self.state, "COMPOSITOR_COMM": "tuna-compositor", "GREETER": "tuna-greeter",
            "LOGIN_SERVICE": "gdm-password", "faillock_status": lambda: {"count": self.failures},
            "greeter_processes": lambda uids: {"greeter_clients": [{"pid": 4000, "uid": 600}]},
        }
        exec(guest_body(self.FUNCTIONS), self.scope)

    def call(self, *args, **_kwargs):
        self.calls.append(args)
        if args[:2] == ("loginctl", "list-sessions"):
            return "\n".join(f"{key} {value['User']} name seat0" for key, value in self.sessions.items())
        if args[:2] == ("loginctl", "show-seat"):
            return self.active
        if args[:2] == ("loginctl", "show-session"):
            return "\n".join(f"{key}={value}" for key, value in ({"Id": args[2]} | self.sessions.get(args[2], {})).items())
        if args[:2] == ("loginctl", "activate"):
            self.active = args[2]
            return ""
        if args[:2] == ("loginctl", "terminate-session"):
            del self.sessions[args[2]]
            return ""
        if args[0] == "faillock":
            self.failures = 0
            return ""
        if args[0] == "pgrep":
            return "1200\n1300"
        if args[0] == "journalctl":
            return "\n".join(self.lines)
        raise AssertionError(args)

    def test_the_observation_names_sessions_one_compositor_and_the_greeter(self):
        observed = self.scope["userswitch_observe"](1700)
        self.assertEqual(observed["sessions"], [{"id": "2", "locked_hint": "yes", "active": False}])
        self.assertEqual(observed["seat_active"],
                         {"id": "c3", "class": "greeter", "service": "gdm-launch-environment"})
        self.assertEqual([row["pid"] for row in observed["compositors"]], [1200], "a child is not a compositor")
        self.assertEqual(observed["greeter"], {
            "page": "prompt", "page_user": "tuna-test", "users": ["tuna-test", "tuna-zz-switch"],
            "channel": "reauthentication", "reauthenticated": 1, "questions": 1, "answers": 1})
        self.assertIs(observed["locked"], True)

    def test_the_seat_is_read_before_the_locks(self):
        # The lock comes before the switch, so only this order cannot show the
        # login window beside a lock state from before the lock.
        self.scope["userswitch_observe"](1700)
        verbs = [args[1] for args in self.calls if args[0] == "loginctl"]
        self.assertLess(verbs.index("show-seat"), verbs.index("list-sessions"))

    def test_stop_ends_only_new_greeters_and_clears_the_tally(self):
        self.sessions["c1"] = dict(self.sessions["c3"], Active="no")
        del self.sessions["c3"]
        self.active = "2"
        self.scope["userswitch_start"]()
        with self.assertRaises(RuntimeError):
            self.scope["userswitch_start"]()
        self.sessions["c3"] = {"User": "600", "Class": "greeter", "Service": "gdm-launch-environment",
                               "Active": "yes", "LockedHint": "no"}
        self.active, self.failures = "c3", 1
        result = self.scope["userswitch_stop"]()
        self.assertEqual(result, {"restored": True, "errors": [], "failures": 0})
        self.assertEqual(sorted(self.sessions), ["2", "c1"])
        self.assertEqual(self.active, "2")
        self.assertFalse(self.state.exists())
        self.assertEqual(self.scope["userswitch_stop"](), {"restored": True, "errors": [], "failures": None})

    def test_the_observer_admits_the_switch_user_row(self):
        names = next(node for node in ast.parse(FOCUS.read_text()).body
                     if isinstance(node, ast.Assign) and node.targets[0].id == "END_SESSION_LABELS")
        self.assertIn("Switch User…", ast.literal_eval(names.value))


class Lane(unittest.TestCase):
    def test_the_gate_follows_the_keyring_on_both_images(self):
        body = next(node for node in ast.parse(LANE.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "run_lifecycle").body
        keyring = next(i for i, node in enumerate(body) if "vm_lock_keyring" in ast.unparse(node))
        statements = body[keyring + 2:keyring + 4]
        for published in (True, False):
            ran, rows = [], []
            scope = dict.fromkeys(("qmp", "agent", "evidence", "record"))
            scope |= {"published": published, "password_unlock": "clock",
                      "open_power_menu_row": lambda _qmp, _agent, row, rows=rows: rows.append(row)}

            def run(*args, ran=ran):
                args[4]()
                ran.append(args[5])
            with self.subTest(published=published), patch("vm_lock_user_switch.run", run):
                exec(compile(ast.Module(body=statements, type_ignores=[]), str(LANE), "exec"), scope)
                self.assertEqual((ran, rows), (["clock"], ["Switch User…"]))

    def test_the_published_test_layer_ships_what_the_gate_calls(self):
        layer = (LANE.parents[1] / "packaging/marlin/vm-lane/Containerfile.published").read_text()
        # The guest operations, the second account's fixture, the power menu's
        # observer, and the login screen's traces, which the gate judges.
        for helper in ("tuna-vm-lifecycle", "tuna-vm-desktop-gates", "tuna-vm-shell-focus"):
            self.assertIn(f"COPY packaging/marlin/vm-lane/{helper} /usr/libexec/{helper}\n", layer)
        self.assertIn("COPY packaging/marlin/vm-lane/tuna-greeter-trace.conf "
                      "/usr/lib/systemd/user/tuna-greeter.service.d/90-tuna-vm-lane.conf\n", layer)


if __name__ == "__main__":
    unittest.main()
