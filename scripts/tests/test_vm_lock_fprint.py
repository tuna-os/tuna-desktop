"""V-LOCK-FPRINT's judgement, its drive against a scripted session, and the
guest operations around the fprintd mock; no VM."""
import ast
import copy
import hashlib
import json
import os
import pathlib
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import vm_lock_fprint as gate

GUEST = ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
LANE = ROOT / "scripts/tuna-vm-lane"
FAST = {"LOCK_TIMEOUT": 0.05, "CLAIM_TIMEOUT": 0.05, "HOLD": 0.03, "MIN_HOLD": 0.02, "RESTART_TIMEOUT": 0.1,
        "UNLOCK_TIMEOUT": 0.05, "RECOVER_TIMEOUT": 0.1, "WAKE_INTERVAL": 0.01, "POLL": 0.002}
WORKER = {"pid": 4100, "uid": 0, "comm": "gdm-session-wor", "exe": "/usr/lib/gdm-session-worker", "pam_fprintd": True}
OWNER = "gdm 51.1.1-1.1"


class Session:
    """A locked session, GDM's worker with pam_fprintd and the fprintd mock,
    plus the faults the gate must catch."""

    def __init__(self, fault=None):
        self.fault = fault
        self.locked = self.curtain = self.claimed = self.verifying = self.running = False
        self.enrolled, self.counts, self.actions = True, {}, []
        self.passwords, self.keyed, self.serial = [], [], 0
        self.power_save_mode = 3 if fault == "dark" else 0
        self.gone = self.returned = self.spent = self.unlocked_by_password = False
        self.tries, self.max_tries = 0, 3
        self.keyring_locked = self.relocked = False

    # The machine's keyboard.
    def keys(self, *keys):
        self.keyed.append(keys)
        if keys == ("meta_l", "l") and self.fault != "never-locks":
            self.locked, self.curtain = True, True
        elif keys == ("esc",) and self.locked and self.curtain:
            self.curtain = False
            self.begin()
        elif keys == ("ctrl",):
            self.power_save_mode = 0

    def count(self, member):
        self.counts[member] = self.counts.get(member, 0) + 1

    def begin(self):
        if self.gone:
            return
        self.tries = 0
        after = self.spent and self.unlocked_by_password
        if after and self.fault == "no-offer-after":
            return
        if self.fault != "never-asks":
            self.count("ListEnrolledFingers")
        if self.fault == "never-claims" or (self.returned and self.fault == "no-reclaim") or not (self.enrolled or self.fault == "claims-without-prints"):
            return
        self.count("Claim")
        self.count("VerifyStart")
        self.claimed = self.verifying = True

    def unlock(self):
        self.locked = False
        if self.fault != "keeps-claim":
            self.claimed = self.verifying = False

    def serial_mark(self):
        self.serial += 100
        return self.serial

    def answer_password(self, mark):
        self.passwords.append(("question", mark))
        if self.curtain or self.fault == "no-question":
            return None
        if not (self.fault == "password-refused" or (self.gone and self.fault == "vanish-password-refused")):
            if self.spent and self.fault == "exhausted-password-refused":
                return 7
            self.unlocked_by_password = self.spent
            self.password_opens_keyring()
            self.unlock()
        return 7

    def password_unlock(self):
        self.passwords.append(("clock", None))
        self.password_opens_keyring()
        self.unlock()

    def password_opens_keyring(self):
        if self.fault not in ("password-keeps-keyring", "keyring-stuck"):
            self.keyring_locked = False

    def keyring(self):
        """The login keyring as `keyring-state` reads it."""
        unlocked = not self.locked and self.counts.get("Claim", 0) > 0
        row = {"daemon": {"name": ":1.20", "pid": 1500, "uid": 1000, "start_ticks": 77,
                          "executable": "/usr/bin/gnome-keyring-daemon"},
               "exists": True, "locked": self.keyring_locked, "prompt": False}
        kept = self.relocked and not self.locked
        if kept and self.fault == "relock-daemon-changes":
            row["daemon"] |= {"pid": 1600, "start_ticks": 99}
        if kept and self.fault == "relock-prompts":
            row["prompt"] = True
        if unlocked and self.fault == "keyring-locks":
            row["locked"] = True
        elif self.fault == "keyring-missing":
            row |= {"exists": False, "locked": None}
        elif self.fault == "keyring-unowned":
            row |= {"daemon": None, "exists": False, "locked": None}
        elif unlocked and self.fault == "keyring-daemon-restarts":
            row["daemon"] |= {"pid": 1600, "start_ticks": 99}
        elif unlocked and self.fault == "keyring-prompts":
            row["prompt"] = True
        elif self.fault == "keyring-unreadable":
            return {"fixture_error": "CalledProcessError: busctl"}
        return row

    def claimant(self):
        if not self.claimed:
            return None
        return {"compositor-claims": WORKER | {"uid": 1000, "exe": "/usr/bin/tuna-compositor", "pam_fprintd": False},
                "helper-claims": WORKER | {"uid": 1000, "exe": "/usr/bin/tuna-compositor"},
                "module-not-mapped": WORKER | {"pam_fprintd": False},
                "claimant-gone": None}.get(self.fault, WORKER)

    def run(self, action, *arguments, timeout=30):
        self.actions.append(action)
        if action == "inventory":
            return {"state": {"locked": self.locked, "power_save_mode": self.power_save_mode}}
        if action == "fprint-start":
            if self.fault == "start-fails":
                return {"fixture_error": "RuntimeError: /usr/lib/security/pam_fprintd.so is not installed"}
            self.running = True
            return {"max_tries": self.max_tries, "package": "fprintd 1.94.5-1", "shipped": False, "pam_service": "/usr/lib/pam.d/gdm-fingerprint",
                    "pam_service_sha256": "a5" * 32, "pam_service_owner": OWNER}
        if action == "fprint-stop":
            self.running = self.claimed = self.verifying = False
            if self.fault == "stop-times-out":
                raise TimeoutError("guest agent")
            restored = self.fault != "not-restored"
            return {"restored": restored, "errors": [] if restored else ["fprintd.service is still masked"]}
        if action == "keyring-unlock":
            if self.fault != "keyring-stuck":
                self.keyring_locked = False
            return {}
        if action == "keyring-state":
            return self.keyring()
        if action == "keyring-lock":
            self.relocked = True
            self.keyring_locked = self.fault != "relock-ignored"
            return {"locked": [], "prompt": self.fault == "lock-prompts"}
        if not self.running:
            return {"fixture_error": "FileNotFoundError: control"}
        processes = {"compositor": [900], "shell": [901]}
        if action == "fprint-vanish":
            self.gone, self.claimed, self.verifying = True, False, False
            if self.fault == "vanish-unlocks":
                self.unlock()
        if action in ("fprint-vanish", "fprint-gone"):
            assert self.gone, action
            if self.fault in ("compositor-restarts", "shell-restarts"):
                processes[self.fault.split("-")[0]] = [999]
            return {"locked": self.locked, "masked": self.fault != "unmasked",
                    "bus_owner": 555 if self.fault == "fprintd-returns" else None, "processes": processes}
        if action == "fprint-return":
            self.gone, self.returned, self.counts = False, True, {}
        if action == "fprint-press":
            if not self.verifying:
                if self.spent and self.fault == "exhausted-match-unlocks":
                    self.unlock()
                if self.spent and self.fault == "reclaims-after-exhaustion":
                    self.begin()
                return {"fixture_error": "RuntimeError: the fprintd mock refused Press: "
                                         "net.reactivated.Fprint.Test.Error.NotVerifying"}
            if arguments == ("verify-match",):
                if not (self.fault == "match-stays-locked"
                        or (self.returned and self.fault == "return-stays-locked")):
                    if self.relocked and self.fault == "finger-reopens-keyring":
                        self.keyring_locked = False
                    if not (self.relocked and self.fault == "again-stays-locked"):
                        self.unlock()
            elif self.fault == "no-match-unlocks":
                self.unlock()
            elif self.fault == "gives-up":
                self.verifying = False
            else:
                self.tries += 1
                if self.tries < self.max_tries or self.fault == "never-exhausts":
                    self.count("VerifyStart")
                else:
                    self.spent = True
                    self.claimed = self.verifying = False
                    if self.fault == "exhaustion-unlocks":
                        self.unlock()
        elif action == "fprint-enrolled":
            self.enrolled = arguments == ("true",)
        else:
            assert action in ("fprint-state", "fprint-return"), action
        return {"state": {"claimed": self.claimed, "action": "verify" if self.verifying else None,
                          "verify_done": False, "counts": dict(self.counts),
                          "enrolled": ["right-index-finger"] if self.enrolled else []},
                "claimant": self.claimant(), "locked": self.locked, "processes": processes,
                "log": [{"kind": "call", "member": "Claim"}]}


class Drive(unittest.TestCase):
    def drive(self, session):
        records, error = [], None
        with tempfile.TemporaryDirectory() as evidence, patch.multiple(gate, **FAST):
            try:
                gate.run(session, session, evidence, lambda *args: records.append(args), session.serial_mark,
                         session.answer_password, session.password_unlock)
            except RuntimeError as caught:
                error = caught
            written = json.loads(Path(evidence, "lock-fprint.json").read_text())
        self.assertEqual([row[0] for row in records], ["V-LOCK-FPRINT"])
        self.assertEqual(session.actions.count("fprint-stop"), 1, "the mock never outlives the gate")
        self.assertFalse(session.running)
        return records[0][1], records[0][2], written, error

    def fails(self, fault, text):
        session = Session(fault)
        ok, detail, written, error = self.drive(session)
        self.assertFalse(ok)
        self.assertIn(text, detail)
        self.assertFalse(session.locked, "the tour goes on unlocked")
        return session, written, error

    def test_the_finger_unlocks_and_the_password_does_without_prints(self):
        session = Session()
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertIn(f"/usr/lib/pam.d/gdm-fingerprint of {OWNER}", detail)
        self.assertIn("emulated fprintd", detail)
        self.assertIn("not in the shipped image", detail)
        # Every lock by Super+L, every curtain by Escape alone; one password
        # after fprintd vanished and one for the control, each for the
        # question of its own lock's conversation.
        self.assertEqual(session.keyed, [("meta_l", "l"), ("esc",)] * 6)
        self.assertEqual(session.passwords, [("question", 200), ("question", 400), ("question", 600)])
        self.assertLess(session.actions.index("fprint-vanish"), session.actions.index("fprint-return"))
        self.assertEqual(session.counts["Claim"], 3)
        self.assertEqual({value["step"] for value in written["samples"]} - set(gate.STEPS),
                         {"lock", "vanish-lock", "return-lock", "max-lock", "max-retry", "again-lock",
                          "no-prints-lock", "no-prints-asked"})
        self.assertEqual(written["log"], [{"kind": "call", "member": "Claim"}])
        self.assertEqual(gate.problems(written | {"samples": []})[0][:14], "never observed")

    def test_the_login_keyring_is_watched_around_the_first_finger(self):
        session = Session()
        ok, detail, written, _ = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIn("login keyring", detail)
        steps = [row["step"] for row in written["keyring"] if row["step"] in gate.KEYRING_STEPS]
        self.assertEqual(steps[:2], ["before", "locked"])
        self.assertEqual(set(steps[2:]), {"unlocked"})
        press = [index for index, action in enumerate(session.actions) if action == "fprint-press"][1]
        self.assertEqual(session.actions[press - 1], "keyring-state", "recorded while locked, before the match")
        self.assertGreater(session.actions.index("keyring-lock"), press)

    def test_a_keyring_locked_before_a_fingerprint_unlock_stays_locked_until_the_password(self):
        session = Session()
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertIn("locked before a fingerprint unlock stays locked", detail)
        rows = {step: [row for row in written["keyring"] if row["step"] == step] for step in ("relock", "kept",
                                                                                           "reopened")}
        self.assertEqual({row["keyring"]["locked"] for row in rows["relock"] + rows["kept"]}, {True})
        self.assertEqual({row["session"] for row in rows["kept"]}, {False})
        self.assertIs(rows["reopened"][-1]["keyring"]["locked"], False)
        self.assertEqual(written["reopen"], {"forced": False, "restored": True, "errors": []})
        self.assertNotIn("keyring-unlock", session.actions, "the password reopened it, not the cleanup")

    def test_a_locked_keyring_that_a_fingerprint_unlock_does_not_keep_locked_fails(self):
        for fault, text in (("relock-ignored", "the login keyring did not lock"),
                            ("lock-prompts", "the login keyring did not lock"),
                            ("finger-reopens-keyring", "did not stay locked through the fingerprint unlock"),
                            ("relock-daemon-changes", "did not serve the locked keyring"),
                            ("relock-prompts", "a keyring prompt was shown with the keyring locked"),
                            ("password-keeps-keyring", "the password did not reopen the login keyring")):
            with self.subTest(fault):
                _, _, error = self.fails(fault, text)
                self.assertIsNone(error)

    def test_cleanup_reopens_the_keyring_the_gate_locked_and_never_passes(self):
        for fault in ("password-keeps-keyring", "again-stays-locked"):
            with self.subTest(fault):
                session = Session(fault)
                ok, detail, written, error = self.drive(session)
                self.assertFalse(ok)
                self.assertIsNone(error)
                self.assertFalse(session.keyring_locked)
                if fault == "password-keeps-keyring":
                    self.assertIn("keyring-unlock", session.actions)
                    self.assertTrue(written["reopen"]["forced"])
                    self.assertIn("only the cleanup reopened", detail)

    def test_a_keyring_that_cannot_be_reopened_stops_the_tour(self):
        _, written, error = self.fails("keyring-stuck", "the password did not reopen")
        self.assertFalse(written["reopen"]["restored"])
        self.assertIn("login keyring was not reopened", str(error))

    def test_a_keyring_that_a_fingerprint_unlock_does_not_leave_open_fails(self):
        for fault, text in (("keyring-locks", "the login keyring was locked"),
                            ("keyring-missing", "the login collection did not exist"),
                            ("keyring-unowned", "no process owned the secrets service"),
                            ("keyring-daemon-restarts", "the same secrets daemon"),
                            ("keyring-prompts", "a keyring prompt"),
                            ("keyring-unreadable", "keyring-state: CalledProcessError")):
            with self.subTest(fault):
                self.fails(fault, text)

    def test_a_wrong_claimant_fails(self):
        for fault in ("compositor-claims", "helper-claims", "module-not-mapped", "claimant-gone"):
            with self.subTest(fault):
                _, _, error = self.fails(fault, "not claimed by GDM's root session worker")
                self.assertIsNone(error)

    def test_a_finger_that_does_not_match_must_not_unlock(self):
        self.fails("no-match-unlocks", "did not stay locked")

    def test_a_pam_fprintd_that_gives_up_after_one_finger_fails(self):
        self.fails("gives-up", "did not begin another verification")

    def test_a_match_that_leaves_the_session_locked_fails_and_is_unlocked_by_password(self):
        session, _, error = self.fails("match-stays-locked", "did not unlock the session")
        self.assertIsNone(error)
        self.assertEqual(session.passwords, [("question", 100)])

    def test_an_fprintd_that_vanishes_mid_scan_must_not_unlock(self):
        session, _, error = self.fails("vanish-unlocks", "did not stay locked after fprintd vanished")
        self.assertIsNone(error)
        self.assertNotIn("fprint-return", session.actions)

    def test_a_password_that_does_not_unlock_after_fprintd_vanished_fails(self):
        self.fails("vanish-password-refused", "the password did not unlock the session after fprintd vanished")

    def test_a_returned_fprintd_that_is_not_claimed_again_fails(self):
        self.fails("no-reclaim", "no new verification began once fprintd returned")

    def test_a_finger_that_does_not_unlock_after_fprintd_returned_fails(self):
        self.fails("return-stays-locked", "did not unlock the session after fprintd returned")

    def test_a_vanish_that_leaves_or_revives_fprintd_proves_nothing(self):
        for fault in ("unmasked", "fprintd-returns"):
            with self.subTest(fault):
                self.fails(fault, "fprintd was not kept off the bus")

    def test_a_restarted_compositor_or_lock_screen_fails(self):
        for fault in ("compositor-restarts", "shell-restarts"):
            with self.subTest(fault):
                self.fails(fault, "did not stay the same process")

    def test_an_exhausted_reader_must_not_unlock(self):
        for fault in ("exhaustion-unlocks", "exhausted-match-unlocks"):
            with self.subTest(fault):
                self.fails(fault, "did not stay locked after the last finger")

    def test_a_reader_claimed_again_in_the_exhausted_lock_fails(self):
        self.fails("reclaims-after-exhaustion", "claimed or verified again after the last finger")

    def test_a_pam_fprintd_that_never_gives_up_fails(self):
        self.fails("never-exhausts", "was not released after 3 fingers")

    def test_no_password_unlock_after_exhaustion_fails(self):
        self.fails("exhausted-password-refused", "the password did not unlock the session after the last finger")

    def test_a_next_lock_without_the_offer_fails(self):
        self.fails("no-offer-after", "the next lock did not offer fingerprint again")

    def test_the_fingers_sent_follow_the_installed_max_tries(self):
        for tries in (2, 5):
            with self.subTest(tries):
                session = Session()
                session.max_tries = tries
                ok, detail, written, _ = self.drive(session)
                self.assertTrue(ok, detail)
                sent = [row["sent"] for row in written["inputs"] if row["step"].startswith("max-")]
                self.assertEqual(sent.count("verify-no-match"), tries)

    def test_a_reader_that_stays_claimed_after_the_unlock_fails(self):
        self.fails("keeps-claim", "still claimed")

    def test_a_reader_claimed_without_prints_fails(self):
        self.fails("claims-without-prints", "claimed without enrolled prints")

    def test_a_lock_that_never_offers_the_finger_fails(self):
        self.fails("never-claims", "no fingerprint verification began")

    def test_a_control_that_never_asked_for_prints_proves_nothing(self):
        self.fails("never-asks", "never asked for the enrolled prints")

    def test_a_session_that_never_locks_fails(self):
        session, _, _ = self.fails("never-locks", "did not lock")
        self.assertEqual(session.passwords, [])

    def test_a_password_that_does_not_unlock_fails_and_is_retried_from_the_clock(self):
        for fault in ("password-refused", "no-question"):
            with self.subTest(fault):
                session, _, error = self.fails(fault, "the password did not unlock")
                self.assertIsNone(error)
                self.assertEqual(session.passwords[-1], ("clock", None))

    def test_a_failed_start_is_recorded_and_still_cleaned_up(self):
        session, written, error = self.fails("start-fails", "pam_fprintd.so is not installed")
        self.assertIsNone(error)
        self.assertEqual(session.keyed, [])
        self.assertIsNone(written["start"])

    def test_an_unrestored_guest_fails_and_stops_the_tour(self):
        for fault, text in (("not-restored", "still masked"), ("stop-times-out", "TimeoutError")):
            with self.subTest(fault):
                _, _, error = self.fails(fault, "the guest was not restored")
                self.assertIn(text, str(error))

    def test_a_dark_session_is_lit_for_the_rest_of_the_tour(self):
        session = Session("dark")
        ok, detail, _, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertEqual((session.keyed[-1], session.power_save_mode), (("ctrl",), 0))


class Problems(unittest.TestCase):
    def setUp(self):
        session = Session()
        with tempfile.TemporaryDirectory() as evidence, patch.multiple(gate, **FAST):
            gate.run(session, session, evidence, lambda *args: None, session.serial_mark, session.answer_password,
                     session.password_unlock)
            self.report = json.loads(Path(evidence, "lock-fprint.json").read_text())
        minimum = patch.object(gate, "MIN_HOLD", FAST["MIN_HOLD"])
        minimum.start()
        self.addCleanup(minimum.stop)

    def broken(self, step, index=-1, **changes):
        report = copy.deepcopy(self.report)
        [value for value in report["samples"] if value["step"] == step][index].update(changes)
        return "; ".join(gate.problems(report))

    def test_the_good_record_holds(self):
        self.assertEqual(gate.problems(self.report), [])

    def test_each_broken_observation_fails(self):
        for step, changes, text in (
                ("before", {"enrolled": False}, "did not begin"),
                ("claimed", {"claimant": WORKER | {"exe": "/usr/bin/tuna-compositor"}}, "not claimed by GDM"),
                ("claimed", {"claimant": WORKER | {"pam_fprintd": False}}, "not claimed by GDM"),
                ("claimed", {"claimant": WORKER | {"uid": 1000}}, "not claimed by GDM"),
                ("claimed", {"locked": False}, "waiting for a finger on the locked session"),
                ("no-match", {"claimant": WORKER | {"pid": 4200}}, "the same pam_fprintd"),
                ("match", {"locked": True}, "did not unlock"),
                ("match", {"claimed": True}, "still claimed"),
                ("no-prints", {"claims": 2}, "without enrolled prints"),
                ("password", {"claims": 2}, "without enrolled prints"),
                ("password", {"locked": True}, "the password did not unlock"),
                ("vanish-claimed", {"verifying": False}, "was not scanning when fprintd vanished"),
                ("vanish-password", {"locked": True}, "after fprintd vanished"),
                ("vanished", {"processes": {"compositor": [900], "shell": []}}, "the same process"),
                ("return-claimed", {"claimed": False}, "no new verification began"),
                ("return-match", {"claimed": True}, "after fprintd returned"),
                ("max-claimed", {"claimant": None}, "before the fingers ran out"),
                ("released", {"claimed": True}, "was not released after 3 fingers"),
                ("exhausted", {"locked": False}, "did not stay locked after the last finger"),
                ("exhausted-match", {"locked": False}, "did not stay locked after the last finger"),
                ("exhausted-match", {"claims": 9}, "claimed or verified again"),
                ("exhausted-password", {"verify_starts": 9}, "claimed or verified again"),
                ("exhausted-password", {"locked": True}, "after the last finger that does not match"),
                ("again-claimed", {"claimed": False}, "did not offer fingerprint again"),
                ("again-match", {"locked": True}, "did not offer fingerprint again")):
            with self.subTest(step=step, changes=changes):
                self.assertIn(text, self.broken(step, **changes))

    def test_one_unlocked_sample_in_the_hold_fails(self):
        self.assertIn("did not stay locked", self.broken("no-match", index=0, locked=False))

    def test_a_password_typed_before_the_control_fails(self):
        self.report["inputs"].insert(2, {"step": "claimed", "sent": "password"})
        self.assertIn("a password was typed outside", "; ".join(gate.problems(self.report)))

    def test_an_unknown_max_tries_or_an_unrecorded_late_finger_never_passes(self):
        for value in (None, 0, -1, "3", True):
            report = self.report | {"start": self.report["start"] | {"max_tries": value}}
            self.assertIn("max-tries", "; ".join(gate.problems(report)), value)
        report = copy.deepcopy(self.report)
        report["inputs"] = [row for row in report["inputs"] if row["step"] != "exhausted-match"]
        self.assertIn("no matching finger was tried", "; ".join(gate.problems(report)))
        report = copy.deepcopy(self.report)
        [row for row in report["inputs"] if row["step"] == "max-finger"].pop()
        report["inputs"].remove(next(row for row in report["inputs"] if row["step"] == "max-finger"))
        self.assertIn("fingers that do not match", "; ".join(gate.problems(report)))

    def test_a_password_typed_while_the_keyring_was_to_stay_locked_fails(self):
        rows = self.report["inputs"]
        start = next(i for i, row in enumerate(rows) if row["sent"] == "keyring-lock")
        typed = next(row for row in rows if row["step"] == "password")
        rows.remove(typed)
        rows.insert(start + 1, typed)
        self.assertIn("a password was typed with the keyring locked", "; ".join(gate.problems(self.report)))

    def test_a_locked_keyring_not_watched_long_enough_or_never_seen_fails(self):
        kept = [row for row in self.report["keyring"] if row["step"] == "kept"]
        later = {id(row) for row in kept[1:]}
        report = self.report | {"keyring": [row for row in self.report["keyring"] if id(row) not in later]}
        self.assertIn("the locked keyring was not watched", "; ".join(gate.problems(report)))
        for step in ("relock", "kept", "reopened"):
            report = self.report | {"keyring": [row for row in self.report["keyring"] if row["step"] != step]}
            self.assertIn("locked keyring never observed: " + step, "; ".join(gate.problems(report)))
        report = copy.deepcopy(self.report)
        [row for row in report["keyring"] if row["step"] == "kept"][-1]["session"] = True
        self.assertIn("did not stay unlocked", "; ".join(gate.problems(report)))

    def test_missing_and_malformed_observations_never_pass(self):
        for step in gate.STEPS:
            report = copy.deepcopy(self.report)
            report["samples"] = [value for value in report["samples"] if value["step"] != step]
            self.assertIn("never observed: " + step, "; ".join(gate.problems(report)))
        for step in ("before", "locked", "unlocked"):
            report = copy.deepcopy(self.report)
            report["keyring"] = [row for row in report["keyring"] if row["step"] != step]
            self.assertIn("login keyring never observed: " + step, "; ".join(gate.problems(report)))
        for step in ("unlocked", "kept"):
            for key, value in (("daemon", None), ("daemon", {}), ("exists", None), ("locked", None),
                               ("prompt", None)):
                report = copy.deepcopy(self.report)
                row = [row for row in report["keyring"] if row["step"] == step][-1]["keyring"]
                row[key] = value
                self.assertTrue(gate.problems(report), (step, key, value))
                del row[key]
                self.assertIn("malformed", "; ".join(gate.problems(report)), (step, key))
        report = copy.deepcopy(self.report)
        report["keyring"] = report["keyring"][:3]
        self.assertIn("not watched", "; ".join(gate.problems(report)))
        for key in ("start", "samples", "inputs", "stop", "keyring", "keyring_lock", "reopen"):
            for value in (None, {}, "x"):
                with self.subTest(key=key, value=value):
                    self.assertTrue(gate.problems(self.report | {key: value}))
            self.assertTrue(gate.problems({name: self.report[name] for name in self.report if name != key}))
        for key in ("locked", "claimed", "claims", "claimant", "elapsed", "processes", "masked", "bus_owner"):
            report = copy.deepcopy(self.report)
            for value in report["samples"]:
                value.pop(key, None)
            self.assertIn("malformed", "; ".join(gate.problems(report)), key)

    def test_an_unrecorded_pam_service_file_never_passes(self):
        for key, values in (("pam_service_sha256", (None, "", "a5" * 31, "a5" * 32 + "\n", "A5" * 32, "zz" * 32, 5, [])),
                            ("pam_service_owner", (None, "", " ", "gdm", OWNER + "\n", 5, []))):
            for value in values:
                with self.subTest(key=key, value=value):
                    report = self.report | {"start": self.report["start"] | {key: value}}
                    self.assertIn("PAM service file was not recorded", "; ".join(gate.problems(report)))
            start = {name: value for name, value in self.report["start"].items() if name != key}
            self.assertIn(key, "; ".join(gate.problems(self.report | {"start": start})))

    def test_an_unrestored_guest_fails(self):
        self.report["stop"] = {"restored": False, "errors": ["still masked"]}
        self.assertIn("still masked", "; ".join(gate.problems(self.report)))


class Lane(unittest.TestCase):
    def test_the_gate_follows_faillock_on_the_source_built_image_only(self):
        body = next(node for node in ast.parse(LANE.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "run_lifecycle").body
        recorded = next(i for i, node in enumerate(body) if isinstance(node, ast.Expr)
                        and "record('V-LOCK-FAILLOCK'" in ast.unparse(node))
        self.assertIn("lock-screen faillock not enforced", ast.unparse(body[recorded + 1]))
        for published in (True, False):
            ran = []
            scope = dict.fromkeys(("qmp", "agent", "evidence", "record", "password_unlock"))
            scope |= {"published": published, "serial_path": "serial", "complete_serial": lambda _path: "12345",
                      "lock_password": lambda text, mark: ((text, mark), False)}
            with self.subTest(published=published), \
                    patch("vm_lock_fprint.run", lambda *args: ran.append((args[4](), args[5](9)))):
                exec(compile(ast.Module(body=[body[recorded + 2]], type_ignores=[]), str(LANE), "exec"), scope)
                self.assertEqual(ran, [] if published else [(5, ("tuna", 9))])

    def test_the_test_layer_alone_installs_fprintd_and_the_mock(self):
        layer = (GUEST.parent / "Containerfile").read_text()
        install = re.search(r"pacman -Syu --needed --noconfirm (.*) \\", layer).group(1).split()
        self.assertIn("fprintd", install)
        self.assertLess(layer.index("> /usr/share/tuna-vm/shipped-packages.txt"), layer.index("pacman -Syu"))
        self.assertIn("COPY --chmod=0755 scripts/lib/tuna-fprintd-mock.py /usr/libexec/tuna-fprintd-mock\n", layer)
        receipt = re.search(r"&& sha256sum (.*?)> /usr/share/tuna-vm/shipped-payload\.sha256", layer, re.S).group(1)
        self.assertIn("/usr/lib/pam.d/gdm-password", receipt)
        self.assertNotIn("gdm-fingerprint", receipt, "the gdm51 overlay replaces it with its candidate's copy")
        for other in ("packaging/marlin/Containerfile", "packaging/marlin/vm-lane/Containerfile.published"):
            text = (ROOT / other).read_text()
            for absent in ("fprintd-mock", " fprintd "):
                self.assertFalse(absent in text, f"{absent!r} in {other}")


class Guest(unittest.TestCase):
    """The guest operations on real files, with systemd, the bus and the mock
    scripted."""

    NAMES = ("fprint_control", "fprint_claimant", "fprint_log", "fprint_state", "fprint_start", "fprint_press",
             "fprint_enrolled", "fprint_stop", "await_fixture", "fprint_serve", "fprint_processes",
             "fprint_gone", "fprint_vanish", "fprint_return",
             "fprint_max_tries")

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = root = Path(temporary.name)
        self.module, self.dir, self.mask = root / "pam_fprintd.so", root / "mock", root / "fprintd.service"
        self.module.write_text("")
        (root / "state.json").write_text('{"locked": true}')
        self.calls, self.active, self.requests, self.owner = [], False, [], None
        self.service, self.fault = root / "gdm-fingerprint", None
        self.service.write_text("auth required pam_fprintd.so\n")
        body = [node for node in ast.parse(GUEST.read_text()).body
                if isinstance(node, ast.FunctionDef) and node.name in self.NAMES]
        self.assertEqual(len(body), len(self.NAMES))
        self.scope = {
            "pathlib": SimpleNamespace(Path=self.path), "os": os, "json": json, "hashlib": hashlib, "time": __import__("time"),
            "subprocess": subprocess, "shutil": shutil, "socket": socket, "call": self.call,
            "OWNER": SimpleNamespace(pw_name="tuna-test", pw_uid=1000), "COMPOSITOR_COMM": "tuna-compositor",
            "SHELL_GTK": "tuna-shell-gtk", "STATE": root / "state.json",
            "FPRINT_SERVICE": "gdm-fingerprint", "FPRINT_MODULE": self.module, "FPRINT_DIR": self.dir,
            "FPRINT_BUS": "net.reactivated.Fprint", "FPRINTD_UNIT": "fprintd.service", "FPRINTD_MASK": self.mask,
            "FPRINT_MOCK": "/usr/libexec/tuna-fprintd-mock", "FPRINT_MOCK_UNIT": "mock.service",
            "FPRINT_LOG_ENTRIES": 200, "pam_service_file": lambda _name: self.service,
            "pam_stack_modules": lambda _name: [("auth", "pam_fprintd.so")],
            "system_bus_pid": lambda name: self.owner if name == "net.reactivated.Fprint" else 77}
        exec(compile(ast.Module(body=body, type_ignores=[]), str(GUEST), "exec"), self.scope)

    def path(self, *parts):
        if parts == ("/usr/share/tuna-vm/shipped-packages.txt",):
            (self.root / "shipped").write_text("gdm 51.1-1\nlibfprint 1.94-1\n")
            return self.root / "shipped"
        return pathlib.Path(*parts)

    def call(self, *args, check=True):
        self.calls.append(args)
        if args[:2] == ("systemctl", "is-active"):
            return "active" if self.active and args[2] == "mock.service" else "inactive"
        if args[:2] == ("systemctl", "mask"):
            self.mask.symlink_to("/dev/null")
        if args[:2] == ("systemctl", "unmask") and self.fault != "stays-masked":
            self.mask.unlink()
        if args == ("systemctl", "stop", "mock.service"):
            self.active, self.owner = False, None
        if args[0] == "systemctl" and args[1] == "show":
            return "4242"
        if args[0] == "systemd-run":
            if self.fault == "mock-fails":
                raise subprocess.CalledProcessError(1, args, stderr="no")
            self.active, self.owner = True, 4242
            self.serve(Path(args[args.index("--control") + 1]))
            Path(args[args.index("--log") + 1]).write_text(
                '{"kind": "property", "member": "scan-type"}\n'
                '{"kind": "call", "member": "Claim", "args": ["tuna-test"], "mono": 1.0}\n')
        if args[0] == "pgrep":
            self.assertEqual(args[1:4], ("-u", "1000", "-x"))
            return {"tuna-compositor": "900", "tuna-shell-gtk": "901"}[args[4]]
        if args[:2] == ("pacman", "-Qqo"):
            if self.fault == "unowned":
                raise subprocess.CalledProcessError(1, args, stderr=f"error: No package owns {args[2]}")
            self.assertEqual(args[2:], (str(self.service),))
            return "gdm"
        return {("pacman", "-Q", "gdm"): OWNER, ("pacman", "-Q", "fprintd"): "fprintd 1.94.5-1"}.get(args, "")

    def serve(self, path):
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.bind(str(path))
        listener.listen()

        def answer():
            while True:
                try:
                    connection, _ = listener.accept()
                except OSError:
                    return
                with connection, connection.makefile("rw") as stream:
                    request = json.loads(stream.readline())
                    self.requests.append((request["member"], request["args"]))
                    refused = request["args"][:1] == ["verify-match"]
                    stream.write(json.dumps({"error": "NotVerifying"} if refused else
                                            {"state": {"claimed": False, "claim_owner": None}}) + "\n")
        threading.Thread(target=answer, daemon=True).start()
        self.addCleanup(listener.close)
        self.addCleanup(listener.shutdown, socket.SHUT_RDWR)

    def test_the_mock_replaces_a_masked_fprintd_and_is_undone(self):
        started = self.scope["fprint_start"]()
        self.assertEqual((started["shipped"], started["pam_service"], started["claimant"], started["locked"]),
                         (False, str(self.service), None, True), "libfprint is not fprintd")
        self.assertEqual((started["pam_service_sha256"], started["pam_service_owner"]),
                         (hashlib.sha256(b"auth required pam_fprintd.so\n").hexdigest(), OWNER))
        self.assertEqual(started["max_tries"], 3)
        self.assertLess(self.calls.index(("pacman", "-Q", "gdm")),
                        self.calls.index(("systemctl", "mask", "--runtime", "fprintd.service")))
        self.assertEqual([row["member"] for row in started["log"]], ["Claim"])
        self.assertEqual(self.dir.stat().st_mode & 0o777, 0o700)
        order = [args[1] for args in self.calls if args[0] == "systemctl"]
        self.assertLess(order.index("mask"), order.index("stop"), "nothing can activate fprintd once it stopped")
        self.assertIn("--system-bus", next(args for args in self.calls if args[0] == "systemd-run"))
        self.scope["fprint_press"]("verify-no-match")
        self.scope["fprint_enrolled"]("false")
        self.assertEqual(self.requests[-2:], [("Press", ["verify-no-match", True]), ("SetEnrolled", [False])])
        with self.assertRaisesRegex(RuntimeError, "refused Press: NotVerifying"):
            self.scope["fprint_press"]("verify-match")
        with self.assertRaisesRegex(RuntimeError, "already started"):
            self.scope["fprint_start"]()
        for _ in range(2):
            self.assertEqual(self.scope["fprint_stop"](), {"restored": True, "errors": []})
            self.assertFalse(self.dir.exists() or self.mask.is_symlink() or self.active)

    def test_the_mock_vanishes_with_fprintd_still_masked_and_returns(self):
        with self.assertRaisesRegex(RuntimeError, "not masked"):
            self.scope["fprint_vanish"]()
        self.scope["fprint_start"]()
        gone = self.scope["fprint_vanish"]()
        self.assertEqual(gone, {"locked": True, "masked": True, "bus_owner": None,
                                "processes": {"compositor": [900], "shell": [901]}})
        self.assertNotIn(("systemctl", "unmask", "--runtime", "fprintd.service"), self.calls)
        returned = self.scope["fprint_return"]()
        self.assertEqual((returned["locked"], returned["processes"]["shell"], self.active), (True, [901], True))
        self.assertEqual(sum(args[0] == "systemd-run" for args in self.calls), 2)
        self.assertEqual(self.scope["fprint_stop"](), {"restored": True, "errors": []})

    def test_max_tries_comes_from_the_installed_service_and_what_it_includes(self):
        self.assertEqual(self.scope["fprint_max_tries"]("gdm-fingerprint"), 3)
        for text, tries in (("auth required pam_fprintd.so max-tries=5 timeout=9\n", 5),
                            ("# pam_fprintd.so max-tries=9\n-auth [success=done] pam_fprintd.so max-tries=1\n", 1),
                            ("auth substack inner\n", 7)):
            self.service.write_text(text)
            (self.root / "inner").write_text("auth required /usr/lib/security/pam_fprintd.so max-tries=7\n")
            self.scope["pam_service_file"] = lambda name: self.service if name == "gdm-fingerprint" else self.root / name
            self.assertEqual(self.scope["fprint_max_tries"]("gdm-fingerprint"), tries, text)

    def test_keyring_unlock_gives_the_daemon_the_fixture_password(self):
        actions = next(node.value for node in ast.parse(GUEST.read_text()).body
                       if isinstance(node, ast.Assign) and ast.unparse(node.targets[0]) == "FIXTURE_ACTIONS")
        action = dict(zip((key.value for key in actions.keys), actions.values))["keyring-unlock"]
        sent = []
        scope = {"keyring_client": lambda *args: sent.append(args) or {}, "KEYRING_FIXTURE_PASSWORD": "tuna"}
        self.assertEqual(eval(compile(ast.Expression(action), str(GUEST), "eval"), scope)(), {})
        self.assertEqual(sent, [("unlock", "tuna")])

    def test_only_known_fingers_and_enrolments_are_sent(self):
        for action, value in (("fprint_press", "verify-disconnected"), ("fprint_enrolled", "yes")):
            with self.assertRaises(ValueError):
                self.scope[action](value)

    def test_a_missing_module_or_service_is_refused_before_anything_changes(self):
        self.module.unlink()
        with self.assertRaisesRegex(RuntimeError, "pam_fprintd.so is not installed"):
            self.scope["fprint_start"]()
        self.service = None
        with self.assertRaisesRegex(RuntimeError, "gdm-fingerprint PAM service is not installed"):
            self.scope["fprint_start"]()
        self.assertEqual(self.calls, [])

    def test_an_unowned_service_file_is_refused_before_anything_changes(self):
        self.fault = "unowned"
        with self.assertRaisesRegex(RuntimeError, f"no installed package owns {re.escape(str(self.service))}"):
            self.scope["fprint_start"]()
        self.assertFalse(self.dir.exists() or self.mask.is_symlink())
        self.assertEqual({args[0] for args in self.calls} - {"pacman"}, set())

    def test_a_half_started_mock_is_undone(self):
        self.fault = "mock-fails"
        with self.assertRaises(subprocess.CalledProcessError):
            self.scope["fprint_start"]()
        self.assertTrue(self.mask.is_symlink())
        self.assertTrue(self.scope["fprint_stop"]()["restored"])
        self.assertFalse(self.dir.exists() or self.mask.is_symlink())

    def test_an_fprintd_left_masked_is_reported(self):
        self.scope["fprint_start"]()
        self.fault = "stays-masked"
        stopped = self.scope["fprint_stop"]()
        self.assertFalse(stopped["restored"])
        self.assertIn("still masked", stopped["errors"][0])
        self.assertFalse(self.active or self.dir.exists())

    def test_the_claimant_is_named_by_its_own_process(self):
        process = self.root / "77"
        process.mkdir()
        (process / "status").write_text("Name:\tgdm-session-wor\nUid:\t1000\t0\t0\t0\n")
        (process / "comm").write_text("gdm-session-wor\n")
        (process / "exe").symlink_to("/usr/lib/gdm-session-worker")
        maps = "7f00-7f01 r-xp 00000000 00:1 9    {}\n7ffc-7ffd rw-p 00000000 00:00 0    [stack]\n"
        for module, mapped in (("/usr/lib/security/pam_fprintd.so", True), ("/usr/lib/security/pam_unix.so", False)):
            (process / "maps").write_text(maps.format(module))
            self.assertEqual(self.scope["fprint_claimant"](":1.9", self.root),
                             WORKER | {"pid": 77, "pam_fprintd": mapped})
        shutil.rmtree(process)
        self.assertIsNone(self.scope["fprint_claimant"](":1.9", self.root), "gone between the two reads")


if __name__ == "__main__":
    unittest.main()
