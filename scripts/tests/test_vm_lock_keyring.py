"""V-LOCK-KEYRING's judgement, its drive against a scripted session, and the
guest operations around the login keyring; no VM."""
import ast
import copy
import hashlib
import json
import os
import pathlib
import re
import shlex
import subprocess
import sys
import tempfile
import unittest
import uuid
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import vm_lock_keyring as gate

GUEST = ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
LANE = ROOT / "scripts/tuna-vm-lane"
FAST = {"LOCK_TIMEOUT": 0.05, "HOLD": 0.03, "MIN_HOLD": 0.02, "UNLOCK_TIMEOUT": 0.05, "RECOVER_TIMEOUT": 0.1,
        "WAKE_INTERVAL": 0.01, "POLL": 0.002}
LEADER = 1200
DAEMON = {"name": ":1.20", "pid": 1500, "uid": 1000, "executable": "/usr/bin/gnome-keyring-daemon", "start_ticks": 77}
LINES = [{"type": "auth", "control": "optional", "arguments": [], "file": "/usr/lib/pam.d/gdm-password",
          "line": "auth optional pam_gnome_keyring.so"},
         {"type": "session", "control": "optional", "arguments": ["auto_start"], "file": "/usr/lib/pam.d/gdm-password",
          "line": "session optional pam_gnome_keyring.so auto_start"}]


def unlocked(pid):
    return {"message": gate.UNLOCKED, "pid": pid, "exe": gate.WORKER}


class Session:
    """A session whose lock-screen password also unlocks the login keyring,
    plus the faults the gate must catch."""

    def __init__(self, fault=None):
        self.fault = fault
        self.locked = self.prompt = self.item = self.started = False
        self.keyring = fault == "login-locked"
        self.exists = fault != "no-collection"
        self.daemon = None if fault == "no-daemon" else dict(DAEMON)
        self.keyed, self.typed, self.actions, self.records = [], [], [], []
        self.failures, self.power_save_mode = 0, 3 if fault == "dark" else 0

    def state(self):
        return {"daemon": copy.copy(self.daemon), "exists": bool(self.daemon and self.exists),
                "locked": self.keyring if self.daemon and self.exists else None, "prompt": self.prompt}

    # The machine's keyboard.
    def keys(self, *keys):
        self.keyed.append(keys)
        if keys == ("meta_l", "l") and self.fault != "never-locks":
            self.locked = True
            if self.fault == "lock-opens-keyring":
                self.keyring = False
        elif keys == ("esc",):
            self.prompt = False
        elif keys == ("ctrl",):
            self.power_save_mode = 0

    def lock_password(self, text, raise_curtain=False, mark=None):
        self.typed.append((text, raise_curtain, mark))
        if self.fault == "no-question":
            return None, False
        if text != "tuna":
            self.failures += 1
            if self.fault == "wrong-opens-keyring":
                self.keyring = False
            if self.fault == "wrong-opens-session":
                self.locked = False
            if self.fault == "wrong-is-recorded":
                self.records.append(unlocked(1300))
            return 7, self.fault != "wrong-not-refused"
        self.open()
        return 8, False

    def open(self):
        self.locked = False
        if self.fault != "tally-stays":
            self.failures = 0
        if self.fault == "keyring-stays-locked":
            return
        if self.fault == "daemon-replaced":
            self.daemon["pid"] = 1600
        self.keyring = False
        if self.fault != "no-unlock-record":
            self.records.append(unlocked(1300))

    def password_unlock(self):
        self.typed.append(("clock", False, None))
        self.open()

    def run(self, action, *arguments, timeout=30):
        self.actions.append(action)
        if action == "inventory":
            return {"state": {"locked": self.locked, "power_save_mode": self.power_save_mode}}
        if action == "keyring-state":
            return self.state()
        if action == "keyring-start":
            if self.fault == "start-fails":
                return {"fixture_error": "RuntimeError: GDM's gdm-password PAM service is not installed"}
            self.started = True
            start = {"state": self.state(), "session_uid": 1000, "leader": LEADER, "login_records": [unlocked(LEADER)],
                     "pam_service": "/usr/lib/pam.d/gdm-password", "pam_service_owner": "gdm 51.1.1-1.1",
                     "pam_service_sha256": "a5" * 32, "pam_lines": LINES, "module_installed": True,
                     "package": "gnome-keyring 1:51.1-1", "failures": self.failures}
            return start | {"no-module": {"module_installed": False}, "no-package": {"package": ""},
                            "no-auth-line": {"pam_lines": LINES[1:]}, "no-session-line": {"pam_lines": LINES[:1]},
                            "another-unlocked": {"login_records": [unlocked(1300)]},
                            "other-owner": {"state": self.state() | {
                                "daemon": DAEMON | {"executable": "/usr/bin/oo7"}}},
                            }.get(self.fault, {})
        if action == "keyring-store":
            if self.fault == "store-fails":
                return {"fixture_error": "RuntimeError: keyring store failed"}
            self.item = True
            return {"stored": True, "prompt": self.fault == "store-prompts"}
        if action == "keyring-lock":
            self.keyring = self.fault != "never-locks-keyring"
            self.prompt = self.fault == "client-prompts"
            return {"locked": [], "prompt": False}
        if action == "keyring-read":
            return {"matches": self.item and self.fault != "item-lost"}
        if action == "keyring-records":
            return {"records": list(self.records)}
        assert action == "keyring-stop", action
        if self.fault == "stop-times-out":
            raise TimeoutError("guest agent")
        result = {"restored": self.fault != "not-restored", "errors": [], "forced_unlock": self.keyring and self.item,
                  "failures": self.failures}
        if self.item:
            self.keyring = False
        self.item, self.failures = False, 0
        return result if result["restored"] else result | {"errors": ["1 test items are left"]}


def drive(session):
    records, error = [], None
    with tempfile.TemporaryDirectory() as evidence, patch.multiple(gate, **FAST):
        try:
            gate.run(session, session, evidence, lambda *args: records.append(args), lambda: len(session.keyed),
                     session.lock_password, session.password_unlock)
        except RuntimeError as caught:
            error = caught
        text = Path(evidence, "lock-keyring.json").read_text()
    return records, text, error


class Drive(unittest.TestCase):
    def fails(self, fault, text):
        session = Session(fault)
        records, written, error = drive(session)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, False)], fault)
        self.assertIn(text, records[0][2])
        self.assertEqual(session.actions.count("keyring-stop"), 1)
        self.assertFalse(session.locked, "the tour goes on unlocked")
        return session, json.loads(written), error

    def test_the_password_unlocks_both_and_a_wrong_one_neither(self):
        session = Session()
        records, written, error = drive(session)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, True)], records)
        self.assertIsNone(error)
        self.assertEqual([row[:2] for row in session.typed], [("tuna", True), ("wrongpass", True), ("tuna", False)])
        self.assertIsNotNone(session.typed[2][2], "the right password waits for the question after the refusal")
        self.assertEqual((session.keyring, session.item, session.failures), (False, False, 0))
        self.assertNotIn("wrongpass", written)
        self.assertNotIn('"tuna"', written, "no password is ever written")

    def test_a_login_that_left_no_unlocked_keyring_changes_nothing(self):
        for fault, text in (
                ("start-fails", "is not installed"), ("no-daemon", "no process owned"),
                ("no-collection", "does not exist"), ("login-locked", "is locked after the password login"),
                ("no-module", "is not installed"), ("no-package", "not recorded"),
                ("no-auth-line", "auth stack"), ("no-session-line", "session stack"),
                ("another-unlocked", "own session worker"), ("other-owner", "not the session user's")):
            with self.subTest(fault):
                session, _, error = self.fails(fault, text)
                self.assertIsNone(error)
                self.assertEqual((session.keyed, session.typed), ([], []))
                self.assertFalse({"keyring-store", "keyring-lock"} & set(session.actions))

    def test_each_fault_fails_and_the_tour_goes_on(self):
        for fault, text in (
                ("store-fails", "keyring store failed"), ("store-prompts", "without a prompt"),
                ("never-locks-keyring", "the login keyring did not lock"), ("never-locks", "did not lock the session"),
                ("lock-opens-keyring", "locked: the session and the login keyring were not locked and locked"),
                ("no-question", "never asked for the password"),
                ("keyring-stays-locked", "did not unlock both"), ("item-lost", "did not read back"),
                ("daemon-replaced", "same daemon process"), ("no-unlock-record", "did not record an unlock"),
                ("wrong-opens-keyring", "refused: the session and the login keyring were not"),
                ("wrong-opens-session", "refused: the session and the login keyring were not"),
                ("wrong-not-refused", "did not refuse the wrong password"),
                ("wrong-is-recorded", "none for the wrong"), ("tally-stays", "still counted")):
            with self.subTest(fault):
                session, _, error = self.fails(fault, text)
                self.assertIsNone(error)
                self.assertEqual((session.keyring, session.item, session.failures), (False, False, 0))

    def test_only_one_wrong_password_is_typed(self):
        for fault in (None, "wrong-opens-keyring", "keyring-stays-locked", "wrong-not-refused"):
            session = Session(fault)
            drive(session)
            self.assertLessEqual([row[0] for row in session.typed].count("wrongpass"), 1)

    def test_an_unrestored_guest_fails_and_stops_the_tour(self):
        for fault, text in (("not-restored", "test items are left"), ("stop-times-out", "TimeoutError")):
            with self.subTest(fault):
                _, _, error = self.fails(fault, "the guest was not restored")
                self.assertIn(text, str(error))

    def test_a_session_that_stays_locked_is_cleaned_up_and_stops_the_tour(self):
        session = Session("no-question")
        session.password_unlock = lambda: None
        records, _, error = drive(session)
        self.assertFalse(records[0][1])
        self.assertIn("did not come back unlocked", str(error))
        self.assertEqual(session.actions.count("keyring-stop"), 1)

    def test_another_clients_prompt_is_dismissed_and_a_dark_session_lit(self):
        for fault, key in (("client-prompts", "esc"), ("dark", "ctrl")):
            session = Session(fault)
            records, _, error = drive(session)
            self.assertTrue(records[0][1], records)
            self.assertIsNone(error)
            self.assertEqual((session.keyed[-1], session.prompt, session.power_save_mode), ((key,), False, 0))


class Problems(unittest.TestCase):
    def setUp(self):
        self.report = json.loads(drive(Session())[1])
        minimum = patch.object(gate, "MIN_HOLD", FAST["MIN_HOLD"])
        minimum.start()
        self.addCleanup(minimum.stop)

    def test_the_good_record_holds(self):
        self.assertEqual(gate.problems(self.report), [])

    def test_a_daemon_the_module_started_itself_counts_as_the_login(self):
        self.report["start"]["login_records"][0]["message"] = gate.STARTED
        self.assertEqual(gate.problems(self.report), [])

    def test_missing_and_malformed_observations_never_pass(self):
        for step in gate.STEPS:
            samples = [value for value in self.report["samples"] if value["step"] != step]
            self.assertIn(step, "; ".join(gate.problems(self.report | {"samples": samples})))
        for key in ("start", "samples", "inputs", "stored", "locks", "reads", "refused", "records", "stop"):
            for value in (None, {}, "x", []):
                with self.subTest(key=key, value=value):
                    self.assertTrue(gate.problems(self.report | {key: value}))
            self.assertTrue(gate.problems({name: self.report[name] for name in self.report if name != key}))

    def test_one_open_sample_while_locked_fails(self):
        for step in ("locked", "relocked", "refused"):
            for change in ({"session": False}, {"keyring": self.report["start"]["state"]}):
                with self.subTest(step=step, change=change):
                    report = copy.deepcopy(self.report)
                    next(value for value in report["samples"] if value["step"] == step).update(change)
                    self.assertIn(f"{step}: the session and", "; ".join(gate.problems(report)))

    def test_an_unlock_only_the_cleanup_did_fails(self):
        self.report["stop"]["forced_unlock"] = True
        self.assertIn("only the cleanup", "; ".join(gate.problems(self.report)))


class Lane(unittest.TestCase):
    def test_the_gate_follows_the_smart_card_on_both_images(self):
        body = next(node for node in ast.parse(LANE.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "run_lifecycle").body
        smartcard = next(i for i, node in enumerate(body) if "vm_lock_smartcard" in ast.unparse(node))
        statements = body[smartcard + 1:smartcard + 3]
        for published in (True, False):
            ran = []
            scope = dict.fromkeys(("qmp", "agent", "evidence", "record"))
            scope |= {"published": published, "serial_path": "serial", "complete_serial": lambda _path: "12345",
                      "lock_password": "types", "password_unlock": "clock"}
            with self.subTest(published=published), \
                    patch("vm_lock_keyring.run", lambda *args, ran=ran: ran.append((args[4](), *args[5:]))):
                exec(compile(ast.Module(body=statements, type_ignores=[]), str(LANE), "exec"), scope)
                self.assertEqual(ran, [(5, "types", "clock")])

    def test_the_published_test_layer_ships_what_the_gate_calls(self):
        layer = (LANE.parents[1] / "packaging/marlin/vm-lane/Containerfile.published").read_text()
        # The guest operations, their D-Bus client's binding and the lock's
        # trace and compositor snapshot, which the drive reads.
        self.assertIn("COPY packaging/marlin/vm-lane/tuna-vm-lifecycle /usr/libexec/tuna-vm-lifecycle", layer)
        self.assertRegex(layer, r"tuna-vm-published-pacman qemu-guest-agent [^&]*python-gobject ")
        self.assertIn("TUNA_COMPOSITOR_STATE=", layer)
        self.assertIn("TUNA_LOCK_TRACE=1", layer)


class Guest(unittest.TestCase):
    """The guest operations on real files, with D-Bus, the journal and the
    session user's client scripted."""

    FUNCTIONS = ("pam_module_lines", "keyring_client", "keyring_state", "keyring_pam_records", "keyring_start",
                 "keyring_store", "keyring_read", "keyring_records", "keyring_stop")
    CONSTANTS = ("KEYRING_MODULE", "KEYRING_BUS", "KEYRING_SERVICE", "KEYRING_LOGIN", "KEYRING_PROMPT_LAYER",
                 "KEYRING_FIXTURE_PASSWORD", "KEYRING_CLIENT")
    PAM = ("#%PAM-1.0\nauth       include   common\n-auth      optional  pam_gnome_keyring.so # it\n"
           "auth       optional  pam_oo7.so\nsession    include   common\n"
           "-session   optional  pam_gnome_keyring.so auto_start\n")

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = root = Path(temporary.name)
        (root / "gdm-password").write_text(self.PAM)
        (root / "common").write_text("auth [success=1 default=ignore] pam_gnome_keyring.so only_if=x\n"
                                     "account required pam_gnome_keyring.so\nauth include common\n")
        (root / "pam_gnome_keyring.so").write_text("")
        proc = root / "proc"
        proc.mkdir()
        (proc / "stat").write_text("1500 (gnome-keyring-d) S " + " ".join(map(str, range(4, 60))))
        (proc / "exe").symlink_to("/usr/bin/gnome-keyring-daemon")
        (root / "state.json").write_text('{"layers": [{"namespace": "tuna-shell-panel"}]}')
        self.state = root / "keyring.json"
        self.owner, self.locked, self.exists, self.items = [":1.20", 1500], False, True, []
        self.failures, self.calls, self.client_calls, self.journal, self.broken = 0, [], [], [], None
        body = [node for node in ast.parse(GUEST.read_text()).body
                if getattr(node, "name", None) in self.FUNCTIONS
                or isinstance(node, ast.Assign) and getattr(node.targets[0], "id", None) in self.CONSTANTS]
        self.assertEqual(len(body), len(self.FUNCTIONS) + len(self.CONSTANTS))
        self.scope = {
            "pathlib": SimpleNamespace(Path=lambda path: proc if path == "/proc/1500" else pathlib.Path(path)),
            "json": json, "hashlib": hashlib, "re": re, "shlex": shlex, "uuid": uuid, "sys": sys,
            "os": SimpleNamespace(readlink=lambda path: str(Path(path).readlink())),
            "time": SimpleNamespace(time=lambda: 1700.25), "call": self.call,
            "subprocess": SimpleNamespace(run=self.client, SubprocessError=subprocess.SubprocessError),
            "OWNER": SimpleNamespace(pw_name="tuna-test", pw_uid=os.getuid()), "RUNTIME": "/run/user/1000",
            "STATE": root / "state.json", "KEYRING_STATE": self.state, "PAM_MODULE_DIR": root,
            "LOGIN_SERVICE": "gdm-password", "bus_owner": lambda _name: self.owner,
            "user_unit": lambda _unit: {"ActiveState": "active"}, "owner_login_session": lambda: {"Id": "2"},
            "faillock_status": lambda: {"count": self.failures},
            "pam_service_file": lambda name: root / name if (root / name).is_file() else None}
        exec(compile(ast.Module(body=body, type_ignores=[]), str(GUEST), "exec"), self.scope)

    def call(self, *args, user=False, check=True):
        self.calls.append(args)
        if args[0] == "busctl":
            self.assertTrue(user)
            self.assertIn("--auto-start=no", args)
            if args[-1] == "Locked":
                return "b true" if self.locked else "b false"
            paths = ["/org/freedesktop/secrets/collection/session"]
            paths += ["/org/freedesktop/secrets/collection/login"] * self.exists
            return f"ao {len(paths)} " + " ".join(f'"{path}"' for path in paths)
        if args[0] == "journalctl":
            self.assertTrue({"_UID=0", "SYSLOG_FACILITY=10"} <= set(args))
            return "\n".join(map(json.dumps, self.journal))
        if args[0] == "faillock":
            self.failures = 0
            return ""
        return {("loginctl", "show-session"): "1200", ("pacman", "-Qqo"): "gdm",
                ("pacman", "-Q"): f"{args[-1]} 51.1-1"}[args[:2]]

    def client(self, command, **options):
        operation, secret = command[-1], options["input"]
        self.assertNotIn(secret or None, command, "a secret goes in on stdin only")
        self.client_calls.append(operation)
        if self.broken == operation:
            return SimpleNamespace(returncode=1, stdout="", stderr="Traceback\nGLib.GError: IsLocked\n")
        if operation == "store":
            self.items.append(secret)
        elif operation == "unlock":
            self.assertEqual(secret, "tuna")
            self.locked = False
        elif operation == "delete" and self.broken != "undeleted":
            self.items.clear()
        result = {"store": {"stored": True, "prompt": False}, "delete": {"left": len(self.items), "prompt": False},
                  "read": {"sha256": [hashlib.sha256(item.encode()).hexdigest() for item in self.items]}}
        return SimpleNamespace(returncode=0, stdout=json.dumps(result.get(operation, {})), stderr="")

    def test_the_start_records_the_login_and_changes_nothing(self):
        self.journal = [{"MESSAGE": gate.UNLOCKED, "_PID": "1200", "_EXE": gate.WORKER},
                        {"MESSAGE": "pam_unix(gdm-password:session): session opened", "_PID": "1200"},
                        {"MESSAGE": [80, 255], "_PID": "1200"}]
        start = self.scope["keyring_start"]()
        self.assertEqual(gate.login_problems(start), [])
        self.assertEqual([(row["type"], row["arguments"]) for row in start["pam_lines"]],
                         [("auth", ["only_if=x"]), ("auth", []), ("session", ["auto_start"])])
        self.assertEqual(start["login_records"], [unlocked(1200)])
        self.assertEqual(start["state"]["daemon"], DAEMON | {"uid": os.getuid(), "start_ticks": 22})
        self.assertEqual(start["pam_service_sha256"], hashlib.sha256(self.PAM.encode()).hexdigest())
        self.assertIn("_PID=1200", next(args for args in self.calls if args[0] == "journalctl"))
        self.assertEqual((self.client_calls, (self.root / "gdm-password").read_text()), ([], self.PAM))
        with self.assertRaisesRegex(RuntimeError, "already begun"):
            self.scope["keyring_start"]()

    def test_an_absent_daemon_is_never_activated(self):
        self.owner = None
        self.assertEqual(self.scope["keyring_state"](),
                         {"daemon": None, "exists": False, "locked": None, "prompt": False})
        self.assertEqual(self.calls, [])

    def test_a_missing_collection_and_a_shown_prompt_are_reported(self):
        self.exists = False
        (self.root / "state.json").write_text('{"layers": [{"namespace": "tuna-keyring-prompt"}]}')
        state = self.scope["keyring_state"]()
        self.assertEqual((state["exists"], state["locked"], state["prompt"]), (False, None, True))

    def test_the_item_reads_back_by_its_digest_and_the_stop_deletes_it(self):
        self.scope["keyring_start"]()
        self.scope["keyring_store"]()
        self.assertNotIn(self.items[0], self.state.read_text(), "the item's value is never written")
        self.assertEqual(self.scope["keyring_read"](), {"matches": True})
        self.scope["keyring_records"]()
        self.assertIn("--since=@1700.250000", self.calls[-1])
        for _ in range(2):
            stopped = self.scope["keyring_stop"]()
            self.assertEqual((stopped["restored"], stopped["errors"], stopped["forced_unlock"]), (True, [], False))
            self.assertEqual((self.items, self.state.exists()), ([], False))
        self.items = ["another"]
        self.state.write_text(json.dumps({"sha256": "00"}))
        self.assertEqual(self.scope["keyring_read"](), {"matches": False})

    def test_the_stop_opens_a_locked_keyring_and_clears_only_the_gates_tally(self):
        self.scope["keyring_start"]()
        self.scope["keyring_store"]()
        self.locked, self.failures = True, 1
        stopped = self.scope["keyring_stop"]()
        self.assertEqual(stopped, {"restored": True, "errors": [], "forced_unlock": True, "failures": 1})
        self.assertEqual((self.locked, self.items, self.failures), (False, [], 0))
        self.assertIn(("faillock", "--user", "tuna-test", "--reset"), self.calls)

    def test_a_stop_before_the_store_touches_no_keyring(self):
        self.assertTrue(self.scope["keyring_stop"]()["restored"])
        self.locked = True
        self.scope["keyring_start"]()
        self.assertTrue(self.scope["keyring_stop"]()["restored"])
        self.assertEqual((self.client_calls, self.locked), ([], True))

    def test_a_failed_cleanup_is_reported_and_can_be_repeated(self):
        for broken, text in (("delete", "IsLocked"), ("undeleted", "1 test items are left"), ("gone", "is gone")):
            with self.subTest(broken):
                self.broken, self.owner = None, [":1.20", 1500]
                self.scope["keyring_start"]()
                self.scope["keyring_store"]()
                self.broken = broken
                if broken == "gone":
                    self.owner = None
                stopped = self.scope["keyring_stop"]()
                self.assertFalse(stopped["restored"])
                self.assertIn(text, stopped["errors"][0])
                self.broken, self.owner = None, [":1.20", 1500]
                self.assertTrue(self.scope["keyring_stop"]()["restored"])

    def test_the_client_script_compiles(self):
        compile(self.scope["KEYRING_CLIENT"], "client", "exec")


if __name__ == "__main__":
    unittest.main()
