"""V-LOCK-SMARTCARD-UNCONFIGURED's judgement, its drive against a scripted session,
and the guest operations around the installed smart-card service; no VM."""
import ast
import copy
import hashlib
import json
import pathlib
import re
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
import vm_lock_smartcard as gate

GUEST = ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
LANE = ROOT / "scripts/tuna-vm-lane"
FAST = {"LOCK_TIMEOUT": 0.05, "QUESTION_TIMEOUT": 0.05, "KEY_PAUSE": 0, "SELECT_TIMEOUT": 0.05, "RETURN_TIMEOUT": 0.05,
        "HOLD": 0.03, "MIN_HOLD": 0.02, "UNLOCK_TIMEOUT": 0.05, "RECOVER_TIMEOUT": 0.1, "WAKE_INTERVAL": 0.01,
        "POLL": 0.002}
START = {"pam_service": "/etc/pam.d/gdm-smartcard", "pam_service_sha256": "a5" * 32,
         "pam_service_lines": ["auth requisite pam_sss.so require_cert_auth allow_missing_name",
                               "auth required pam_env.so"],
         "pam_modules": [["auth", "pam_sss.so"], ["auth", "pam_env.so"]], "missing_modules": [],
         "sssd_configured": False, "sssd_active": False, "enabled": True}
CHOOSE = [("shift", "tab"), ("shift", "tab"), ("spc",), ("tab",), ("tab",), ("tab",), ("tab",), ("spc",)]


ASKS = "Please (re)insert (different) Smartcard"


class Session:
    """A lock screen whose smart-card service runs pam_sss with no sssd
    configured, plus the faults the gate must catch."""

    def __init__(self, fault=None):
        self.fault = fault
        self.locked = self.curtain = self.enabled = False
        self.keyed, self.passwords, self.actions, self.log = [], [], [], []
        self.request, self.power_save_mode = 0, 3 if fault == "dark" else 0
        self.focus, self.rows, self.menu = "entry", False, False
        self.card_open, self.typed = False, ""

    def say(self, event, service, **extra):
        self.log.append("tuna-compositor: lock conversation " + json.dumps(
            {"event": event, "service": service, "request": self.request, "connection": 1, "locked": self.locked}
            | extra))

    def begin(self, service):
        self.request += 1
        self.say("begin", service)
        backend = "helper" if self.fault == "private-helper" else "gdm"
        self.log.append("tuna-compositor: lock verification backend " + json.dumps(
            {"service": "gdm-" + service, "backend": backend}))

    def ask_password(self):
        self.begin("password")
        if self.fault != "never-asks":
            self.say("query", "password", sequence=1, secret=True)

    def choose_card(self):
        """The installed pam_sss with no sssd (sssd src/sss_client/pam_sss.c):
        it asks for a card with a hidden question and ends only once that is
        answered."""
        self.log.append("tuna-shell-gtk: lock auth select service=smartcard")
        self.say("retired", "password", retired=True, authenticated=False, canceled=True)
        self.begin("smartcard")
        if self.fault != "no-message":
            self.say("info", "smartcard", sequence=1)
        if self.fault == "no-card-question":
            self.end_card()
            return
        question = "PIN for Card" if self.fault == "asks-pin" else ASKS
        for _ in range(2 if self.fault == "asks-twice" else 1):
            self.say("query", "smartcard", sequence=1, secret=self.fault != "visible-question")
            self.log.append(f"tuna-shell-gtk: lock auth query service=smartcard step=1 secret=true question={question}")
        self.card_open = True

    def end_card(self):
        self.card_open = False
        if self.fault == "card-unlocks":
            self.locked = False
        self.say("retired", "smartcard", retired=True, authenticated=self.fault == "authenticates",
                 canceled=self.fault == "cancelled")
        if self.fault != "silent":
            self.say("unavailable", "smartcard", sent=True)
        if self.fault == "loops":
            self.begin("smartcard")
        if self.fault != "stays-on-card":
            self.ask_password()

    def type_text(self, text):
        self.typed += text

    # The machine's keyboard.
    def keys(self, *keys):
        self.keyed.append(keys)
        if keys == ("meta_l", "l") and self.fault != "never-locks":
            self.locked = self.curtain = True
        elif keys == ("esc",) and self.curtain:
            self.curtain = False
            self.ask_password()
        elif keys in (("tab",), ("shift", "tab"), ("spc",)):
            self.navigate(keys)
        elif keys == ("ret",) and self.card_open:
            self.end_card()
        elif keys == ("ctrl",):
            self.power_save_mode = 0

    def navigate(self, keys):
        """The hardware session's lock focus at 1280x800, the Power button
        shown, as `actual_gtk_login_options_choose_the_smart_card` walks it."""
        if keys != ("spc",):
            if self.menu:
                ring = ["power", "entry", "password", "card", "options"]
            else:
                ring = ["power", "suspend", "entry", "options"] if self.rows else ["entry", "options", "power"]
            step = 1 if keys == ("tab",) else -1
            self.focus = ring[(ring.index(self.focus) + step) % len(ring)]
        elif self.focus == "power":
            self.rows = not self.rows
        elif self.focus == "options":
            self.menu = not self.menu
        elif self.focus == "card" and self.fault != "misses-the-card":
            self.menu, self.focus = False, "entry"
            self.choose_card()

    def answer_password(self, mark):
        self.passwords.append("question")
        if self.fault == "no-question":
            return None
        if self.fault != "password-refused":
            self.locked = False
        return self.request

    def password_unlock(self):
        self.passwords.append("clock")
        self.locked = False

    def run(self, action, *arguments, timeout=30):
        self.actions.append(action)
        if action == "inventory":
            return {"state": {"locked": self.locked, "power_save_mode": self.power_save_mode}}
        if action == "smartcard-start":
            if self.fault == "start-fails":
                return {"fixture_error": "RuntimeError: GDM's gdm-smartcard PAM service is not installed"}
            self.enabled = True
            return START | {
                "vendor-service": {"pam_service": "/usr/lib/pam.d/gdm-smartcard"},
                "not-pam-sss": {"pam_modules": [["auth", "pam_pkcs11.so"]]},
                "no-require-cert": {"pam_service_lines": ["auth requisite pam_sss.so"]},
                "missing-module": {"missing_modules": ["pam_sss.so"]},
                "configured": {"sssd_configured": True}, "running": {"sssd_active": True}}.get(self.fault, {})
        assert action == "smartcard-stop", action
        self.enabled = False
        if self.fault == "stop-times-out":
            raise TimeoutError("guest agent")
        restored = self.fault != "not-restored"
        return {"restored": restored, "errors": [] if restored else ["the smart-card setting is 'true'"]}


def drive(session):
    records, error = [], None
    with tempfile.TemporaryDirectory() as evidence, patch.multiple(gate, **FAST):
        try:
            gate.run(session, session, evidence, lambda *args: records.append(args), lambda: len(session.log),
                     lambda mark: session.log[mark:], session.answer_password, session.password_unlock)
        except RuntimeError as caught:
            error = caught
        written = json.loads(Path(evidence, "lock-smartcard.json").read_text())
    return records, written, error


class Drive(unittest.TestCase):
    def fails(self, fault, text):
        session = Session(fault)
        records, written, error = drive(session)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, False)])
        self.assertIn(text, records[0][2])
        self.assertEqual(session.actions.count("smartcard-stop"), 1)
        self.assertFalse(session.locked or session.enabled, "the tour goes on unlocked, the setting restored")
        return session, written, error

    def test_unconfigured_sssd_denies_and_leaves_the_password(self):
        session = Session()
        records, written, error = drive(session)
        self.assertEqual([row[:2] for row in records], [(gate.GATE, True)], records)
        self.assertIsNone(error)
        self.assertIn("not a smart-card unlock", records[0][2])
        self.assertEqual(session.keyed, [("meta_l", "l"), ("esc",), *CHOOSE, ("ret",)])
        self.assertEqual(session.typed, gate.NOT_A_PIN)
        self.assertNotEqual(gate.NOT_A_PIN, "tuna", "the account password never goes to the card")
        self.assertEqual(session.passwords, ["question"])
        self.assertNotIn("tuna\"", json.dumps(written["inputs"]), "the password itself is never written")

    def test_each_fault_fails_and_the_tour_goes_on(self):
        for fault, text in (
                ("vendor-service", "not tunaOS's"), ("not-pam-sss", "not tunaOS's"),
                ("no-require-cert", "not tunaOS's"), ("missing-module", "not installed"),
                ("configured", "sssd is configured"), ("running", "sssd is configured"),
                ("never-locks", "did not lock"), ("never-asks", "never asked for the password"),
                ("misses-the-card", "did not choose Smartcard"), ("private-helper", "GDM's channel did not run"),
                ("asks-pin", "asked for something else"), ("asks-twice", "asked for something else"),
                ("visible-question", "asked for something else"), ("no-card-question", "never asked for a card"),
                ("card-unlocks", "did not stay locked"),
                ("authenticates", "unauthenticated"), ("cancelled", "uncancelled"),
                ("loops", "began 2 times"), ("silent", "did not go back to the password"),
                ("stays-on-card", "did not go back to the password"),
                ("no-message", "pam_sss said nothing"), ("start-fails", "is not installed"),
                ("password-refused", "the password did not unlock"), ("no-question", "the password did not unlock")):
            with self.subTest(fault):
                _, _, error = self.fails(fault, text)
                self.assertIsNone(error)

    def test_a_failed_start_presses_nothing(self):
        session, written, _ = self.fails("start-fails", "is not installed")
        self.assertEqual((session.keyed, session.passwords, written["start"]), ([], [], None))

    def test_an_unrestored_guest_fails_and_stops_the_tour(self):
        for fault, text in (("not-restored", "setting is"), ("stop-times-out", "TimeoutError")):
            with self.subTest(fault):
                _, _, error = self.fails(fault, "the guest was not restored")
                self.assertIn(text, str(error))

    def test_a_dark_session_is_lit_for_the_rest_of_the_tour(self):
        session = Session("dark")
        records, _, error = drive(session)
        self.assertTrue(records[0][1], records)
        self.assertIsNone(error)
        self.assertEqual((session.keyed[-1], session.power_save_mode), (("ctrl",), 0))


class Problems(unittest.TestCase):
    def setUp(self):
        self.report = drive(Session())[1]
        minimum = patch.object(gate, "MIN_HOLD", FAST["MIN_HOLD"])
        minimum.start()
        self.addCleanup(minimum.stop)

    def test_the_good_record_holds(self):
        self.assertEqual(gate.problems(self.report), [])

    def test_missing_and_malformed_observations_never_pass(self):
        for step in gate.STEPS:
            samples = [value for value in self.report["samples"] if value["step"] != step]
            self.assertIn(step, "; ".join(gate.problems(self.report | {"samples": samples})))
        for key in ("start", "samples", "inputs", "trace", "stop"):
            for value in (None, {}, "x", []):
                with self.subTest(key=key, value=value):
                    self.assertTrue(gate.problems(self.report | {key: value}))
            self.assertTrue(gate.problems({name: self.report[name] for name in self.report if name != key}))
        for key, value in (("pam_service_sha256", "a5" * 31), ("pam_service", ""), ("sssd_configured", None),
                           ("enabled", "true"), ("enabled", False)):
            with self.subTest(key=key, value=value):
                self.assertTrue(gate.problems(self.report | {"start": self.report["start"] | {key: value}}))

    def test_one_unlocked_sample_before_the_password_fails(self):
        for step in ("asked", "chosen", "card", "back", "hold"):
            report = copy.deepcopy(self.report)
            next(value for value in report["samples"] if value["step"] == step)["locked"] = False
            self.assertIn("did not stay locked", "; ".join(gate.problems(report)))

    def test_a_torn_trace_record_fails_only_while_it_is_there(self):
        whole = Session()
        whole.locked = True
        whole.ask_password()
        torn = [whole.log[0], whole.log[-1][:-9]]
        self.assertEqual([row["kind"] for row in gate.conversation(torn)], ["conversation", "malformed"])
        self.assertNotIn("malformed", [row["kind"] for row in gate.conversation(whole.log)])
        self.report["trace"].append({"kind": "malformed", "service": gate.SERVICE})
        self.assertIn("malformed record", "; ".join(gate.problems(self.report)))

    def test_a_password_typed_for_the_card_fails(self):
        self.report["inputs"].insert(3, {"step": "choose", "sent": "password"})
        self.assertIn("not typed exactly once", "; ".join(gate.problems(self.report)))


class Lane(unittest.TestCase):
    def test_the_gate_follows_fingerprint_on_the_source_built_image_only(self):
        body = next(node for node in ast.parse(LANE.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "run_lifecycle").body
        fingerprint = next(i for i, node in enumerate(body) if "vm_lock_fprint" in ast.unparse(node))
        for published in (True, False):
            ran = []
            scope = dict.fromkeys(("qmp", "agent", "evidence", "record", "password_unlock"))
            scope |= {"published": published, "serial_path": "serial", "complete_serial": lambda _path: "12345",
                      "session_records": lambda text: [text], "lock_password": lambda text, mark: ((text, mark), False)}
            with self.subTest(published=published), \
                    patch("vm_lock_smartcard.run", lambda *args: ran.append((args[4](), args[5](3), args[6](9)))):
                exec(compile(ast.Module(body=[body[fingerprint + 1]], type_ignores=[]), str(LANE), "exec"), scope)
                self.assertEqual(ran, [] if published else [(5, ["45"], ("tuna", 9))])


class Guest(unittest.TestCase):
    """The guest operations on real files, with dconf and the journal scripted."""

    NAMES = ("smartcard_missing_modules", "smartcard_start", "smartcard_stop")
    TEXT = "#%PAM-1.0\n\nauth requisite pam_sss.so require_cert_auth\nauth required pam_env.so\n"

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = root = Path(temporary.name)
        self.state, self.service = root / "state.json", root / "gdm-smartcard"
        self.service.write_text(self.TEXT)
        (root / "pam_env.so").write_text("")
        self.value, self.calls, self.stuck, self.active = "", [], False, "inactive"
        body = [node for node in ast.parse(GUEST.read_text()).body
                if isinstance(node, ast.FunctionDef) and node.name in self.NAMES]
        self.assertEqual(len(body), len(self.NAMES))
        self.scope = {
            "pathlib": pathlib, "json": json, "hashlib": hashlib, "re": re,
            "subprocess": subprocess, "call": self.call,
            "SMARTCARD_SERVICE": "gdm-smartcard", "SMARTCARD_KEY": "/key", "SMARTCARD_STATE": self.state,
            "PAM_MODULE_DIR": root, "SSSD_CONFIG": root / "sssd",
            "pam_service_file": lambda _name: self.service,
            "pam_stack_modules": lambda _name: [("auth", "pam_sss.so"), ("auth", "pam_env.so")]}
        exec(compile(ast.Module(body=body, type_ignores=[]), str(GUEST), "exec"), self.scope)

    def call(self, *args, user=False, check=True):
        self.calls.append(args)
        if args[0] == "dconf":
            self.assertTrue(user)
            if args[1] == "write":
                self.value = args[3]
            elif args[1] == "reset" and not self.stuck:
                self.value = ""
            return self.value
        if args[0] == "gsettings":
            return self.value or "false"
        self.assertEqual(args, ("systemctl", "is-active", "sssd.service"))
        return self.active

    def test_the_installed_service_is_recorded_and_the_setting_restored(self):
        for before in ("", "false", "true"):
            with self.subTest(before=before):
                self.value = before
                started = self.scope["smartcard_start"]()
                self.assertEqual(started["pam_service_sha256"], hashlib.sha256(self.TEXT.encode()).hexdigest())
                self.assertEqual(started["pam_service_lines"], self.TEXT.splitlines()[2:])
                self.assertEqual((started["missing_modules"], started["enabled"], started["sssd_configured"],
                                  started["sssd_active"]), (["pam_sss.so"], True, False, False))
                with self.assertRaisesRegex(RuntimeError, "already on"):
                    self.scope["smartcard_start"]()
                for _ in range(2):
                    self.assertEqual(self.scope["smartcard_stop"](), {"restored": True, "errors": []})
                    self.assertEqual((self.value, self.state.exists()), (before, False))
        self.assertEqual(self.service.read_text(), self.TEXT, "login policy is never edited")

    def test_a_missing_service_changes_nothing(self):
        self.service = None
        with self.assertRaisesRegex(RuntimeError, "is not installed"):
            self.scope["smartcard_start"]()
        self.assertEqual(self.calls, [])
        self.assertTrue(self.scope["smartcard_stop"]()["restored"])

    def test_a_setting_that_stays_on_is_reported(self):
        self.scope["smartcard_start"]()
        self.stuck = True
        stopped = self.scope["smartcard_stop"]()
        self.assertFalse(stopped["restored"])
        self.assertIn("'true'", stopped["errors"][0])

    def test_a_configured_or_running_sssd_is_recorded(self):
        (self.root / "sssd/conf.d").mkdir(parents=True)
        (self.root / "sssd/conf.d/card.conf").write_text("")
        self.active = "active"
        started = self.scope["smartcard_start"]()
        self.assertEqual((started["sssd_configured"], started["sssd_active"]), (True, True))


if __name__ == "__main__":
    unittest.main()
