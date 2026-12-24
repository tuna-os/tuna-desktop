"""V-LOCK-SECOND-USER's judgement, its drive against a scripted seat with two
users, and the guest operations that make, observe and remove the second
account; no VM."""
import ast
import copy
import json
import os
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
import vm_lock_second_user as gate

GUEST = ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
LANE = ROOT / "scripts/tuna-vm-lane"
FAST = {"SWITCH_TIMEOUT": 0.05, "GREETER_TIMEOUT": 0.05, "ASK_TIMEOUT": 0.05, "LOGIN_TIMEOUT": 0.05,
        "RETURN_TIMEOUT": 0.05, "HOLD": 0.03, "MIN_HOLD": 0.02, "RECOVER_TIMEOUT": 0.1, "POLL": 0.002,
        "KEY_GAP": 0}
FIRST, SECOND = "tuna-test", gate.SECOND
PASSWORDS = {FIRST: "tuna", SECOND: gate.SECOND_PASSWORD}


class Seat:
    """A seat with two accounts: Switch User… locks the active session and
    shows GDM, whose password logs the second user in or returns to the first;
    plus the faults to catch."""

    def __init__(self, fault=None):
        self.fault = fault
        self.active = "2"
        self.locked = {"2": False}
        self.greeter = False
        self.page = self.page_user = self.channel = None
        self.cursor = 0
        self.users = [SECOND, FIRST]
        self.account = False
        self.sessions = {FIRST: ["2"], SECOND: []}
        self.compositors = {FIRST: [{"pid": 1200, "start_ticks": 55}], SECOND: []}
        self.reauthenticated = self.questions = self.answers = self.failures = 0
        self.text, self.typed, self.keyed, self.actions = "", [], [], []
        self.overview = False

    def active_user(self):
        return next((name for name, ids in self.sessions.items() if self.active in ids), None)

    def switch(self):
        self.keyed.append("Switch User…")
        leaving = self.active
        if self.fault != ("not-locked" if leaving == "2" else "second-not-locked"):
            self.locked[leaving] = True
        self.active, self.greeter, self.page, self.cursor = "c3", True, "users", 0

    def switch_first(self):
        self.switch()

    def switch_second(self):
        if self.fault == "no-second-row":
            raise RuntimeError("bounded physical Tab did not focus Switch User…")
        self.switch()

    def keys(self, *keys):
        self.keyed.append(keys)
        if keys == ("down",):
            self.cursor += 1
        elif keys == ("esc",):
            self.overview = False
        elif keys == ("ret",) and self.greeter and self.page == "users":
            self.page, self.page_user = "prompt", self.users[self.cursor]
            self.channel = "reauthentication" if self.sessions[self.page_user] else "greeter"
            if self.fault == "fresh-login-on-return" and self.page_user == FIRST:
                self.channel = "greeter"
            self.questions += 1
        elif keys == ("ret",) and self.greeter:
            self.answer()

    def type_text(self, text):
        self.typed.append(text)
        self.text = text

    def answer(self):
        self.answers += 1
        user = self.page_user
        accepted = self.text == PASSWORDS[user]
        if self.fault == "second-password-unlocks" and user == FIRST:
            accepted = accepted or self.text == PASSWORDS[SECOND]
        if not accepted:
            self.failures += user == FIRST and self.fault != "wrong-not-counted"
            self.questions += 1
            return
        self.greeter = False
        if user == SECOND:
            if self.fault == "second-never-logs-in":
                self.greeter = True
                return
            self.sessions[SECOND] = ["5"]
            self.locked["5"], self.active, self.overview = False, "5", True
            self.compositors[SECOND] = [{"pid": 2400, "start_ticks": 900}]
            if self.fault == "shared-compositor":
                self.compositors[SECOND] = list(self.compositors[FIRST])
            if self.fault == "two-second-sessions":
                self.sessions[SECOND].append("6")
            if self.fault == "first-unlocked-while-away":
                self.locked["2"] = False
            return
        self.reauthenticated += 1
        self.active, self.failures = "2", 0
        self.locked["2"] = self.fault == "stays-locked"
        if self.fault == "second-left-unlocked":
            self.locked["5"] = False
        if self.fault == "second-session-ends":
            self.sessions[SECOND], self.compositors[SECOND] = [], []
        if self.fault == "second-first-session":
            self.sessions[FIRST].append("7")
        if self.fault == "new-compositor":
            self.compositors[FIRST] = [{"pid": 3000, "start_ticks": 99}]

    def password_unlock(self):
        self.typed.append("clock")
        if self.active == "2" and self.fault != "never-unlocks":
            self.locked["2"] = False

    def rows(self, name):
        return [{"id": each, "active": each == self.active,
                 "locked_hint": "yes" if self.locked.get(each) else "no"} for each in self.sessions[name]]

    def first(self):
        greeter_active = self.greeter and self.active == "c3"
        return {"sessions": self.rows(FIRST),
                "seat_active": {"id": self.active, "class": "greeter" if greeter_active else "user",
                                "service": "gdm-launch-environment" if greeter_active else "gdm-password"},
                "compositors": copy.deepcopy(self.compositors[FIRST]), "locked": self.locked["2"],
                "power_save_mode": 0,
                "greeter": {"page": self.page if greeter_active else None,
                            "page_user": self.page_user if greeter_active else None,
                            "users": self.users if greeter_active else [], "channel": self.channel,
                            "reauthenticated": self.reauthenticated, "questions": self.questions,
                            "answers": self.answers},
                "failures": self.failures}

    def second(self):
        identity = self.sessions[SECOND][0] if self.sessions[SECOND] else None
        locked = self.locked.get(identity) if identity else None
        if self.fault == "second-lock-unreadable":
            locked = None
        return {"sessions": self.rows(SECOND), "compositors": copy.deepcopy(self.compositors[SECOND]),
                "locked": locked, "overview_open": self.overview, "shell": bool(identity)}

    def run(self, action, *arguments, timeout=30):
        self.actions.append((action, *arguments))
        if action == "seconduser-start":
            if self.fault == "start-fails":
                return {"fixture_error": "RuntimeError: the second account already exists"}
            self.account = True
            return {"name": SECOND, "listed": True}
        if action in ("userswitch-start", "userswitch-observe"):
            return self.first()
        if action == "seconduser-observe":
            return self.second()
        if action == "userswitch-activate":
            self.active = "2"
            return {"activated": "2"}
        if action == "unlock-session":
            self.locked["2"] = False
            return {"requested": action}
        if action == "userswitch-stop":
            self.failures, self.greeter = 0, False
            return {"restored": True, "errors": [], "failures": 0}
        assert action == "seconduser-stop", action
        if self.fault == "account-stays":
            return {"fixture_error": "RuntimeError: the second account was not removed"}
        self.account, self.sessions[SECOND], self.compositors[SECOND] = False, [], []
        if self.fault == "removal-locks-first":
            self.locked["2"] = True
        if self.fault == "removal-shows-login":
            self.active, self.greeter, self.page = "c3", True, "users"
        return {"removed": True}


def drive(seat):
    records, error = [], None
    with tempfile.TemporaryDirectory() as evidence, patch.multiple(gate, **FAST):
        try:
            gate.run(seat, seat, evidence, lambda *args: records.append(args), seat.switch_first,
                     seat.switch_second, seat.password_unlock)
        except RuntimeError as caught:
            error = caught
        text = Path(evidence, "lock-second-user.json").read_text()
    return records, text, error


class Drive(unittest.TestCase):
    def fails(self, fault, text):
        seat = Seat(fault)
        records, written, error = drive(seat)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, False)], fault)
        self.assertIn(text, records[0][2])
        self.assertIn(("seconduser-stop",), seat.actions)
        return seat, json.loads(written), error

    def test_a_second_user_logs_in_and_switching_back_returns_the_first_session(self):
        seat = Seat()
        records, written, error = drive(seat)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, True)], records)
        self.assertIsNone(error)
        second = gate.SECOND_PASSWORD
        self.assertEqual(seat.typed, [second, second, "tuna"])
        self.assertEqual((seat.active, seat.locked["2"], seat.failures, seat.account), ("2", False, 0, False))
        self.assertIn(("esc",), seat.keyed, "the new session's startup overview is left")
        self.assertNotIn(second, written)
        self.assertNotIn('"tuna"', written, "no password is ever written")
        self.assertNotIn(("userswitch-activate",), seat.actions)

    def test_each_fault_fails_and_the_first_session_is_restored(self):
        for fault, text in (
                ("not-locked", "was active while a session it left was not locked"),
                ("second-never-logs-in", "never got its own session"),
                ("shared-compositor", "its own compositor"),
                ("two-second-sessions", "never got its own session"),
                ("first-unlocked-while-away", "did not stay locked"),
                ("no-second-row", "did not focus"),
                ("second-not-locked", "was active while a session it left was not locked"),
                ("fresh-login-on-return", "re-authentication"),
                ("second-password-unlocks", "was not refused"),
                ("wrong-not-counted", "was not refused"),
                ("stays-locked", "did not bring back"),
                ("second-left-unlocked", "was not left locked"),
                ("second-lock-unreadable", "lock"),
                ("second-session-ends", "was not left locked"),
                ("second-first-session", "one session"),
                ("new-compositor", "same compositor")):
            with self.subTest(fault):
                seat, _, error = self.fails(fault, text)
                self.assertIsNone(error)
                self.assertEqual((seat.active, seat.locked["2"], seat.account), ("2", False, False))

    def test_a_start_that_fails_drives_nothing_and_still_removes_the_account(self):
        seat, _, error = self.fails("start-fails", "already exists")
        self.assertIsNone(error)
        self.assertEqual((seat.keyed, seat.typed), ([], []))

    def test_an_account_left_behind_stops_the_tour(self):
        _, _, error = self.fails("account-stays", "was not removed")
        self.assertIn("not removed", str(error))

    def test_the_first_session_is_brought_back_after_the_account_is_removed(self):
        seat = Seat("removal-locks-first")
        records, _written, error = drive(seat)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, True)], records)
        self.assertIsNone(error)
        self.assertEqual((seat.locked["2"], seat.typed[-1]), (False, "clock"))

    def test_a_login_window_brought_forward_by_the_removal_is_recorded_not_failed(self):
        seat = Seat("removal-shows-login")
        records, written, error = drive(seat)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, True)], records)
        self.assertIsNone(error)
        self.assertEqual((seat.active, seat.locked["2"], seat.account), ("2", False, False))
        report = json.loads(written)
        self.assertEqual((report["stop"]["forced"], report["stop"]["after_removal"]), ([], ["activate"]))
        self.assertEqual([row["phase"] for row in report["recovery"] if row["seat"] == "c3"], ["after-removal"])
        self.assertEqual({row["phase"] for row in report["recovery"]}, {"before-removal", "after-removal"})

    def test_an_activation_before_the_removal_fails_whatever_follows_it(self):
        seat = Seat("no-second-row")
        run = seat.run

        def removal_shows_login(action, *arguments, **kwargs):
            result = run(action, *arguments, **kwargs)
            if action == "seconduser-stop":
                seat.active, seat.greeter = "c3", True
            return result
        seat.run = removal_shows_login
        records, written, _error = drive(seat)
        self.assertFalse(records[0][1])
        stop = json.loads(written)["stop"]
        self.assertEqual((stop["forced"], stop["after_removal"]), (["activate"], ["activate"]))

    def test_an_unlock_forced_after_the_removal_still_fails(self):
        seat = Seat("removal-locks-first")
        unlock = seat.password_unlock
        seat.password_unlock = lambda: None if not seat.account else unlock()
        records, written, error = drive(seat)
        self.assertFalse(records[0][1])
        self.assertIn("only the cleanup brought the first session back: ['unlock']", records[0][2])
        self.assertIsNone(error)
        self.assertEqual(json.loads(written)["stop"]["forced"], ["unlock"])
        self.assertEqual((seat.locked["2"], seat.account), (False, False))

    def test_a_session_that_stays_locked_is_force_unlocked_and_fails(self):
        seat = Seat("never-unlocks")
        answer = seat.answer
        seat.answer = lambda: None if seat.page_user == FIRST else answer()
        records, _written, error = drive(seat)
        self.assertFalse(records[0][1])
        self.assertIsNone(error)
        self.assertIn(("unlock-session",), seat.actions)
        self.assertIn(("userswitch-activate",), seat.actions)
        self.assertEqual((seat.locked["2"], seat.account), (False, False))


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
        for step in ("second", "left"):
            report = copy.deepcopy(self.report)
            del next(value for value in report["samples"] if value["step"] == step)["second"]
            self.assertTrue(gate.problems(report), step)

    def test_one_open_sample_of_the_first_session_while_away_fails(self):
        for step in gate.AWAY:
            with self.subTest(step=step):
                report = copy.deepcopy(self.report)
                next(value for value in report["samples"] if value["step"] == step)["locked"] = False
                self.assertIn(f"{step}: the first session did not stay locked", "; ".join(gate.problems(report)))

    def test_a_verification_before_the_right_password_fails(self):
        next(value for value in self.report["samples"]
             if value["step"] == "refused")["greeter"]["reauthenticated"] = 1
        self.assertIn("refused: GDM's login window verified", "; ".join(gate.problems(self.report)))

    def test_a_forced_recovery_fails(self):
        self.report["stop"]["forced"] = ["activate"]
        self.assertIn("only the cleanup", "; ".join(gate.problems(self.report)))


def guest_body(functions):
    body = [node for node in ast.parse(GUEST.read_text()).body if getattr(node, "name", None) in functions]
    assert len(body) == len(functions), [getattr(n, "name", None) for n in body]
    return compile(ast.Module(body=body, type_ignores=[]), str(GUEST), "exec")


class Guest(unittest.TestCase):
    """The account operations with useradd, logind and AccountsService
    scripted."""

    FUNCTIONS = ("seconduser_account", "seconduser_start", "seconduser_stop", "seconduser_listed")

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / "environment.conf").write_text(
            "TUNA_COMPOSITOR_STATE=/run/user/1000/tuna-vm-state.json\nTUNA_LOCK_TRACE=1\n")
        for directory in ("users", "icons"):
            (self.root / "accounts" / directory).mkdir(parents=True)
        self.account, self.cached, self.locked, self.sessions = None, False, True, []
        self.calls, self.inputs, self.stuck = [], [], False
        self.scope = {
            "json": json, "pathlib": __import__("pathlib"), "call": self.call, "shlex": __import__("shlex"),
            "subprocess": SimpleNamespace(run=self.process, SubprocessError=subprocess.SubprocessError,
                                          DEVNULL=subprocess.DEVNULL),
            "pwd": SimpleNamespace(getpwnam=self.getpwnam),
            "SECONDUSER": "tuna-zz-second", "SECONDUSER_PASSWORD": "fixture",
            "SECONDUSER_STATE": self.root / "seconduser.json",
            "SESSION_ENVIRONMENT": self.root / "environment.conf",
            "ACCOUNTS_STATE": self.root / "accounts",
            "account_path": lambda _name: "/org/freedesktop/Accounts/User1001",
            "account_property": lambda _path, _name: self.locked,
            "other_user_sessions": lambda _uid: list(self.sessions),
            "await_fixture": self.await_fixture,
        }
        exec(guest_body(self.FUNCTIONS), self.scope)

    def await_fixture(self, predicate, _timeout, what):
        if not predicate():
            raise RuntimeError(what)

    def getpwnam(self, name):
        if self.account != name:
            raise KeyError(name)
        return SimpleNamespace(pw_uid=1001, pw_dir=str(self.root / "home"))

    def process(self, command, input=None, **_kwargs):
        self.calls.append(tuple(command))
        self.inputs.append(input)
        self.locked = False

    def call(self, *args, **_kwargs):
        self.calls.append(args)
        if args[0] == "useradd":
            self.account = args[-1]
        elif args[0] == "userdel" and not self.stuck:
            self.account, self.cached = None, False
        elif "CacheUser" in args:
            self.cached = True
        elif "ListCachedUsers" in args:
            return 'ao 1 "/org/freedesktop/Accounts/User1001"' if self.cached else "ao 0"
        elif args[:2] == ("loginctl", "terminate-user"):
            self.sessions = []
        elif args[0] == "pgrep":
            return ""
        return ""

    def test_start_makes_a_listed_account_with_its_own_password_and_state_file(self):
        self.assertEqual(self.scope["seconduser_start"](), {"name": "tuna-zz-second", "listed": True})
        self.assertIn("tuna-zz-second:fixture\n", self.inputs)
        self.assertNotIn("fixture", " ".join(map(str, self.calls)), "the password is never in an argv")
        config = self.root / "home/.config"
        environment = (config / "environment.d/90-tuna-vm.conf").read_text()
        self.assertIn("TUNA_COMPOSITOR_STATE=/run/user/1001/tuna-vm-state.json\n", environment)
        self.assertNotIn("/run/user/1000", environment)
        self.assertNotIn("TRACE", environment, "the second session adds no lines to later gates' serial log")
        self.assertEqual((config / "gnome-initial-setup-done").read_text(), "yes\n")
        with self.assertRaises(RuntimeError):
            self.scope["seconduser_start"]()

    def test_start_is_not_held_by_a_daemon_the_settings_write_leaves_behind(self):
        # gsettings under dbus-run-session returns at once; what its private bus
        # activated keeps any pipe it inherited, past the call's deadline (#2922).
        def lingering(command, kwargs):
            self.calls.append(tuple(command))
            kwargs["timeout"] = 1
            return subprocess.run(["sh", "-c", "sleep 3 &"], **kwargs)

        def call(*args, **kwargs):
            if "gsettings" not in args:
                return self.call(*args, **kwargs)
            # The guest's own call() reads the command's output through pipes.
            return lingering(args, {"capture_output": True, "text": True, "check": True}).stdout

        def run(command, **kwargs):
            if "gsettings" not in command:
                return self.process(command, **kwargs)
            return lingering(command, kwargs)

        self.scope["call"] = call
        self.scope["subprocess"].run = run
        self.assertEqual(self.scope["seconduser_start"](), {"name": "tuna-zz-second", "listed": True})
        written = next(command for command in self.calls if "gsettings" in command)
        self.assertIn("GIO_USE_VFS=local", written, "no gvfs mount is left in the second user's runtime")

    def test_stop_ends_the_session_and_removes_the_account_until_unlisted(self):
        self.scope["seconduser_start"]()
        self.sessions = ["5"]
        (self.root / "accounts/users/tuna-zz-second").write_text("[User]\n")
        self.assertEqual(self.scope["seconduser_stop"](), {"removed": True})
        self.assertIn(("loginctl", "terminate-user", "1001"), self.calls)
        self.assertIsNone(self.account)
        self.assertFalse((self.root / "accounts/users/tuna-zz-second").exists())
        self.assertFalse((self.root / "seconduser.json").exists())
        self.assertEqual(self.scope["seconduser_stop"](), {"removed": True})

    def test_stop_never_reports_an_account_it_left(self):
        self.scope["seconduser_start"]()
        self.stuck = True
        with self.assertRaises(RuntimeError):
            self.scope["seconduser_stop"]()

    def test_stop_waits_until_accountsservice_no_longer_lists_it(self):
        self.scope["seconduser_start"]()
        original = self.call

        def keeps_listing(*args, **kwargs):
            result = original(*args, **kwargs)
            self.cached = self.cached or args[0] == "userdel"
            return result
        self.scope["call"] = keeps_listing
        with self.assertRaises(RuntimeError):
            self.scope["seconduser_stop"]()


class Shell(unittest.TestCase):
    def test_the_second_shell_answers_the_lanes_controls_query(self):
        replies = [{"fixture_error": "RuntimeError: one second-user shell is required"},
                   {"public_controls": [{"label": "Power Off Menu"}]}]
        asked = []
        agent = SimpleNamespace(run=lambda action, **_kwargs: asked.append(action) or replies.pop(0))
        shell = gate.SecondShell(agent)
        self.assertEqual(shell.run("shell-controls"), {"public_controls": []})
        self.assertEqual(shell.run("shell-controls"), {"public_controls": [{"label": "Power Off Menu"}]})
        self.assertEqual(asked, ["seconduser-shell-controls"] * 2)
        with self.assertRaises(ValueError):
            shell.run("inventory")


class Lane(unittest.TestCase):
    def test_the_gate_follows_the_user_switch_on_the_source_built_image_only(self):
        body = next(node for node in ast.parse(LANE.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "run_lifecycle").body
        index = next(i for i, node in enumerate(body) if "vm_lock_second_user" in ast.unparse(node))
        self.assertIn("vm_lock_user_switch", ast.unparse(body[index - 1]))
        for published in (True, False):
            ran, rows = [], []
            scope = dict.fromkeys(("qmp", "evidence", "record"))
            scope |= {"published": published, "password_unlock": "clock", "agent": "first agent",
                      "open_power_menu_row": lambda _qmp, agent, row, rows=rows: rows.append(
                          (type(agent).__name__, row))}

            def run(*args, ran=ran):
                args[4]()
                args[5]()
                ran.append(args[6])
            with self.subTest(published=published), patch("vm_lock_second_user.run", run):
                exec(compile(ast.Module(body=[body[index]], type_ignores=[]), str(LANE), "exec"), scope)
                self.assertEqual((ran, rows), ([], []) if published else (
                    ["clock"], [("str", "Switch User…"), ("SecondShell", "Switch User…")]))


if __name__ == "__main__":
    unittest.main()
