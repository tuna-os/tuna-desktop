"""Record-free fresh-account journey (tunaOS#4092): host journey against a
simulated guest, plus the guest probe's record detection and its read-only
GDM/AccountsService diagnostics."""
import ast
import hashlib
import json
import os
import pathlib
import runpy
import select
import shutil
import subprocess
import sys
import tempfile
import time
import types
from types import SimpleNamespace
import unittest
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import fresh_accounts  # noqa: E402

GUEST = ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
ADMIN_POLICY = runpy.run_path(str(ROOT / "packaging/marlin/vm-lane/tuna-vm-admin-policy"))
FIXTURE = ROOT / "packaging/marlin/vm-lane/tuna-vm-fresh-accounts"
CONF = "[daemon]\nFallbackSession=tuna\n"
NATIVE_SOURCE = "7b52bdf34be22bc60fef62b157be64b589b13f6a"


def candidate_manifest():
    """Synthetic identity only: these test hashes are never CI evidence."""
    return {
        "schema": 1, "source_repository": "tuna-os/tunaos-packages", "source_commit": NATIVE_SOURCE,
        "architecture": "x86_64",
        "packages": {
            name: {"file": f"{name}-51.1.1-1.1-x86_64.pkg.tar.zst", "version": "51.1.1-1.1", "sha256": digit * 64}
            for name, digit in (("gdm", "a"), ("libgdm", "b"))
        },
        "members": {
            path: {"package": package, "sha256": digit * 64}
            for path, package, digit in (("/usr/bin/gdm", "gdm", "c"),
                                         ("/usr/lib/gdm-session-worker", "gdm", "d"),
                                         ("/usr/lib/libgdm.so.1.0.0", "libgdm", "e"))
        },
    }


def candidate_policy():
    return {"packages": {name: {"returncode": 0, "stdout": f"{name} 51.1.1-1.1\n", "truncated": False}
                         for name in ("gdm", "libgdm")}}


class FakeGuest:
    """Stock GNOME 51 root focus ring and username/password prompts, plus
    guest observations. Group membership and sudo authorization are separate.
    With tuna=True the login screen is Tuna's (#1164): GtkListBox rows, then
    "Not listed?"; Down stops at the last row, Tab from a row moves to the
    next row or out of the list, and hover never moves keyboard focus."""

    def __init__(self, native=True, **faults):
        self.faults = faults
        self.native = native
        self.boot = 1
        self.tuna = faults.get("tuna", False)
        self.records = {"tunaseeded": "[User]\nSystemAccount=false\n"}
        self.records.update(faults.get("records", {}))
        self.groups = {"tuna-test": ["tuna-test"], "tunastd": ["tunastd"],
                       "tunaadmin": ["tunaadmin", "wheel"], "tunaseeded": ["tunaseeded"]}
        self.groups.update(faults.get("groups", {}))
        self.uids = {"tuna-test": 1000, "tunastd": 1001, "tunaadmin": 1002, "tunaseeded": 1003}
        self.sudo_allowed = set(faults.get("sudo_allowed", ("tunaadmin",)))
        self.logged_in = None
        self.logged_out = None
        self.typed = []
        self.auth_attempts = []
        self.logins = []
        self.submitted = []
        self.state_calls = []
        self.trace_actions = []
        self.actions = []
        self.transport_events = []
        self.connections = []
        self.reboot_requests = 0
        self.reboot_pending = False
        self.input_calls = 0
        self.policy_calls = []
        self.key_calls = []
        self.pointer_events = []
        self.pointer_times = []
        self.root_views = []
        self.sleeps = []
        self.session_polls = []
        self.trace_times = []
        self.settle = lambda seconds: None
        self.clock = lambda: 0.0
        self.prompt_since = 0.0
        self.sent = []
        self.frames = []
        self.pointer_parked = False
        fixtures = ("tuna-test", "tunaseeded", "tunastd", "tunaadmin")
        self.initial_cached = fixtures[:faults.get("cached_users", 2)]
        self._show_list()
        self.mode = faults.get("initial_mode", "list" if native else "username")
        self.selected_user = "tuna-test" if self.mode == "password" else None
        self.manual_username = self.mode == "password"

    @property
    def focus_ring(self):
        users = tuple(user for user in ("tuna-test", "tunaseeded", "tunastd", "tunaadmin")
                      if user in self.initial_cached
                      or (user in fresh_accounts.JOURNEY_USERS and user in self.records))
        return (*users, "not-listed") if self.tuna else (*users, "not-listed", "a11y")

    def _hover(self):
        if not self.pointer_parked and not self.tuna:
            self.focus = self.faults.get("hover_focus", 0) % len(self.focus_ring)

    def _show_list(self):
        self.mode, self.entry, self.focus = "list" if self.native else "username", "", 0
        self._hover()
        self.root_views.append(self.focus_ring)

    # QMP
    def cmd(self, command, **args):
        self.input_calls += 1
        if command != "input-send-event" or args != {"events": [
                {"type": "abs", "data": {"axis": "x", "value": 0}},
                {"type": "abs", "data": {"axis": "y", "value": 0}}]}:
            raise AssertionError("expected pointer parking without a click")
        self.pointer_events.append((command, args))
        self.pointer_times.append(self.clock())
        self.pointer_parked = True

    def keys(self, *names):
        self.input_calls += 1
        self.key_calls.append(names)
        # tuna-baseline.Qmp.keys settles each chord, including text characters.
        self.settle(0.15)
        if self.clock() < self.faults.get("shown_at", 0):
            return
        if self.mode == "list":
            self._hover()
        if names == ("esc",):
            if not self.native:
                self.mode, self.entry = "username", ""
                self.prompt_since = self.clock()
                return
            if self.mode == "password" and self.manual_username:
                self.mode, self.entry = "username", ""
            elif self.mode in ("username", "password", "a11y"):
                self._show_list()
        elif self.mode == "list" and self.tuna:
            rows = len(self.focus_ring) - 1
            if names == ("down",) and self.focus < rows - 1:
                self.focus += 1
            elif names == ("up",) and 0 < self.focus < rows:
                self.focus -= 1
            elif names == ("tab",):
                # Past "Not listed?" nothing visible takes focus.
                self.focus += 1
            elif names == ("shift", "tab"):
                self.focus = len(self.focus_ring) if self.focus == 0 else self.focus - 1
            elif names == ("ret",) and self.focus < len(self.focus_ring):
                actor = self.focus_ring[self.focus]
                self.entry = ""
                if actor == "not-listed":
                    self.mode, self.manual_username = "username", True
                else:
                    self.mode, self.selected_user, self.manual_username = "password", actor, False
        elif self.mode == "list":
            if names == ("up",):
                self.focus = max(0, self.focus - 1)
            elif names in (("tab",), ("shift", "tab")):
                delta = -1 if names == ("shift", "tab") else 1
                self.focus = (self.focus + delta) % len(self.focus_ring)
            elif names == ("ret",):
                actor = self.focus_ring[self.focus]
                self.entry = ""
                if actor == "not-listed":
                    self.mode, self.manual_username = "username", True
                elif actor == "a11y":
                    self.mode = "a11y"
                else:
                    self.mode, self.selected_user, self.manual_username = "password", actor, False
        elif names == ("ret",) and self.mode == "username":
            self.selected_user, self.entry, self.mode = self.entry, "", "password"
            self.prompt_since = self.clock()
        elif names == ("ret",) and self.mode == "password":
            user, password = self.selected_user, self.entry
            self.auth_attempts.append((user, password))
            self.entry = ""
            if password == "tuna" and user in self.uids:
                self.submitted.append(user)
                if self.logged_in is None and not self.faults.get("reject_login"):
                    self.logged_in, self.logged_out, self.mode = user, None, "desktop"
                    self.logins.append((self.boot, user))
                    if ((self.native or self.faults.get("write_record") or "saved" in self.faults)
                            and not (self.faults.get("no_record") or self.faults.get("record_on_logout"))):
                        self.records[user] = self.faults.get("saved", "[User]\nSession=tuna\nSystemAccount=false\n")

    def type_text(self, text):
        if not self.native:
            prompt = self.run("greeter-prompt")["prompt"]
            if prompt != self.mode or prompt not in ("username", "password"):
                raise AssertionError("credentials typed before the real prompt was ready")
            self.sent.append((self.clock(), prompt, text))
        self.input_calls += 1
        self.typed.append((self.mode, text))
        self.settle(0.15 * len(text))
        if self.mode in ("username", "password"):
            self.entry += text

    def frame(self, path):
        self.frames.append((pathlib.Path(path).name, self.clock(), self.mode))

    # guest agent
    def connect(self):
        if self.reboot_pending and not self.faults.get("no_actual_boot"):
            self.reboot_pending = False
            self.boot += 1
            self.logged_in = self.logged_out = None
            for user in self.faults.get("missing_retained_record", ()):
                self.records.pop(user, None)
            self.records.update(self.faults.get("retained_records", {}))
            self._show_list()
        number = len(self.connections) + 1
        retired = False
        self.transport_events.append(("connect", number))

        def run(action, *args):
            if retired:
                raise RuntimeError("retired guest agent")
            self.transport_events.append(("run", number, action))
            return self.run(action, *args)

        def close():
            nonlocal retired
            if not retired:
                retired = True
                self.transport_events.append(("close", number))

        def request_reboot():
            if retired:
                raise RuntimeError("retired guest agent")
            self.transport_events.append(("request_reboot", number))
            try:
                return self.request_reboot()
            finally:
                close()

        agent = SimpleNamespace(run=run, request_reboot=request_reboot, close=close)
        self.connections.append(agent)
        return agent

    def request_reboot(self):
        self.reboot_requests += 1
        if self.faults.get("reboot_send_error"):
            raise RuntimeError("reboot send failed")
        self.reboot_pending = True

    def run(self, action, *args):
        self.actions.append(action)
        if action == "gdm-policy":
            self.policy_calls.append((self.boot, self.input_calls, len(self.state_calls)))
            if self.faults.get("policy_error"):
                raise RuntimeError("PRIVATE-GUEST-ERROR")
            return self.faults.get("policy", candidate_policy())
        if action in ("fresh-trace-start", "fresh-trace-stop"):
            self.trace_actions.append((action, len(self.submitted)))
            self.trace_times.append((action, self.clock()))
            if self.faults.get("trace_error"):
                raise RuntimeError("PRIVATE-DIAGNOSTIC-ERROR")
            return {"ready": True} if action.endswith("start") else {"profile": "headers-only", "events": []}
        if action == "greeter":
            boot = self.boot if not self.faults.get("stale_boot") else 1
            ready = self.logged_in is None and not (self.boot > 1 and self.faults.get("unready_greeter"))
            result = {"ready": ready, "boot_id": f"boot-{boot}",
                      "greeter_kind": "tuna-greeter" if self.tuna else "gnome-shell",
                      "greeter_page": "users" if self.tuna and self.clock() >= self.faults.get("shown_at", 0)
                      else None}
            if len(self.logins) == 4 and not self.reboot_requests:
                if self.faults.get("missing_old_boot_id"):
                    result.pop("boot_id")
                elif "old_boot_id" in self.faults:
                    result["boot_id"] = self.faults["old_boot_id"]
            if self.boot > 1 and "new_boot_id" in self.faults:
                result["boot_id"] = self.faults["new_boot_id"]
            return result
        if action == "greeter-prompt":
            delay = self.faults.get(f"{self.mode}_delay", 0)
            ready = not self.faults.get("no_prompt") and self.clock() - self.prompt_since >= delay
            prompt = self.mode if ready else (
                "username" if self.mode == "password" and not self.faults.get("no_prompt") else None)
            return {"pid": 1131, "uid": 60578, "start_ticks": 1200, "atspi_owner": ":1.7",
                    "prompt": prompt}
        if action == "fresh-state":
            user = args[0]
            self.state_calls.append(user)
            if self.faults.get("logout_state_error") and self.logged_out == user:
                raise RuntimeError("guest lifecycle fresh-state failed (exit=1)")
            if user in self.faults.get("missing", ()):
                return {"user": user, "exists": False}
            return {"user": user, "exists": True, "uid": self.uids[user], "groups": self.groups[user],
                    "home": f"/var/home/{user}", "home_exists": True, "record": self.records.get(user),
                    "effective_session": (None if self.faults.get("lost_session") and self.boot > 1
                                          else self.faults.get("effective_by_login", {}).get(
                                              len(self.logins), self.faults.get("effective_session", "tuna"))),
                    "custom_conf": self.faults.get("custom_conf", CONF)}
        if action == "fresh-session":
            user = args[0]
            self.session_polls.append((user, self.clock()))
            sessions = desktop = []
            if self.logged_in == user:
                sessions = [{"Id": "3", "VTNr": "2", "User": str(self.uids[user]),
                             "Service": "gdm-password", "State": "active"}]
                desktop = self.faults.get("desktop", ["tuna-session", "tuna-compositor", "tuna-shell-gtk"])
            return {"user": user, "uid": self.uids[user], "sessions": sessions, "desktop": desktop}
        if action == "fresh-sudo":
            user = args[0]
            allowed = user in self.sudo_allowed or self.faults.get("std_sudo")
            return {"user": user, "returncode": 0 if allowed else 1, "policy_denied": not allowed,
                    "sudo_present": True}
        if action == "fresh-logout":
            if self.logged_in == args[0] and self.faults.get("record_on_logout"):
                self.records[args[0]] = "[User]\nSession=tuna\nSystemAccount=false\n"
            if not self.faults.get("stuck_session"):
                self.logged_in, self.logged_out = None, args[0]
                self._show_list()
            return {"user": args[0]}

        raise ValueError(action)


def journey(guest, gdm_trace=False, candidate_env=None, login_timeout=60):
    # Historical native tests use the real manifest and installed-pair admission,
    # never a patched predicate or a production boolean override.
    with tempfile.TemporaryDirectory() as root:
        if guest.native and candidate_env is None:
            path = pathlib.Path(root) / "manifest.json"
            path.write_text(json.dumps(candidate_manifest()))
            candidate_env = {"TUNA_VM_GDM_NATIVE_CANDIDATE": str(path),
                             "TUNA_VM_GDM_NATIVE_SOURCE_SHA": NATIVE_SOURCE}
        return _journey(guest, gdm_trace=gdm_trace, candidate_env=candidate_env, login_timeout=login_timeout)


def _journey(guest, gdm_trace=False, candidate_env=None, login_timeout=60):
    results = {}
    clock = [0.0]

    def settle(seconds):
        clock[0] += seconds

    def sleep(seconds):
        guest.sleeps.append(seconds)
        settle(seconds)

    guest.settle, guest.clock = settle, lambda: clock[0]

    environment = dict(os.environ)
    for name in ("TUNA_VM_GDM_NATIVE_CANDIDATE", "TUNA_VM_GDM_NATIVE_SOURCE_SHA"):
        environment.pop(name, None)
    environment.update(candidate_env or {})
    with tempfile.TemporaryDirectory() as out, mock.patch.dict(os.environ, environment, clear=True):
        run = fresh_accounts.Journey(guest, guest.connect, lambda greeter: greeter["ready"], out,
                                     lambda name, ok, detail: results.__setitem__(name, (ok, detail)),
                                     sleep=sleep, clock=guest.clock, greeter_timeout=5, login_timeout=login_timeout,
                                     gdm_trace=gdm_trace)
        try:
            passed = run.run()
            error = None
        except RuntimeError as exc:
            passed, error = False, str(exc)
        path = pathlib.Path(out) / "fresh-accounts-receipts.json"
        receipts = json.loads(path.read_text()) if path.exists() else None
        guest.elapsed = clock[0]
        guest.native_required = run.native_required
    return passed, results, error, receipts


def steps(receipts):
    return [receipt["step"] for receipt in receipts]


class JourneyTest(unittest.TestCase):
    def assertFailed(self, results, name):
        self.assertIn(name, results)
        self.assertFalse(results[name][0], results[name][1])

    def test_trace_observes_only_first_standard_login(self):
        guest = FakeGuest()
        passed, results, error, receipts = journey(guest, gdm_trace=True)
        self.assertTrue(passed, (results, error))
        self.assertEqual(guest.trace_actions, [("fresh-trace-start", 0), ("fresh-trace-stop", 1)])
        self.assertEqual(len(guest.submitted), 6)
        self.assertEqual([step for step in steps(receipts) if "trace" in step],
                         ["tunastd-first-trace-start", "tunastd-first-trace-stop"])

    def test_trace_failure_does_not_change_physical_record_gate(self):
        guest = FakeGuest(no_record=True, trace_error=True)
        passed, results, error, receipts = journey(guest, gdm_trace=True)
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-RECORD-CREATED-tunastd")
        self.assertEqual(guest.trace_actions, [("fresh-trace-start", 0), ("fresh-trace-stop", 1)])
        self.assertNotIn("PRIVATE-DIAGNOSTIC-ERROR", json.dumps(receipts))

    def test_trace_stops_before_existing_selection_retry(self):
        guest = FakeGuest(reject_login=True)
        passed, results, error, receipts = journey(guest, gdm_trace=True)
        self.assertFalse(passed)
        self.assertEqual(guest.trace_actions, [("fresh-trace-start", 0), ("fresh-trace-stop", 1)])
        self.assertEqual(len(guest.submitted), fresh_accounts.MAX_LOGIN_ATTEMPTS)

    def test_trace_stops_on_keyboard_exception(self):
        guest = FakeGuest()
        with mock.patch.object(guest, "type_text", side_effect=RuntimeError("input failed")):
            passed, results, error, receipts = journey(guest, gdm_trace=True)
        self.assertFalse(passed)
        self.assertEqual(guest.trace_actions, [("fresh-trace-start", 0), ("fresh-trace-stop", 0)])

    def test_focus_ring_clamps_up_and_wraps_backward(self):
        guest = FakeGuest(cached_users=4, hover_focus=5)
        self.assertEqual(guest.focus_ring[guest.focus], "a11y")
        guest.cmd("input-send-event", events=[
            {"type": "abs", "data": {"axis": "x", "value": 0}},
            {"type": "abs", "data": {"axis": "y", "value": 0}}])
        for _ in range(5):
            guest.keys("up")
        self.assertEqual(guest.focus, 0)
        guest.keys("up")
        self.assertEqual(guest.focus, 0)  # Up must not wrap to A11y.
        guest.keys("shift", "tab")
        self.assertEqual(guest.focus_ring[guest.focus], "a11y")
        guest.keys("shift", "tab")
        self.assertEqual(guest.focus_ring[guest.focus], "not-listed")

    def test_all_cached_counts_hover_positions_and_prompt_modes_complete_six_logins(self):
        expected = [(1, "tunastd"), (1, "tunaadmin"), (1, "tunastd"), (1, "tunaadmin"),
                    (2, "tunastd"), (2, "tunaadmin")]
        for count in range(1, 5):
            for hover in range(count + 2):
                for mode in ("list", "username", "password"):
                    with self.subTest(cached_users=count, hover=hover, mode=mode):
                        guest = FakeGuest(cached_users=count, hover_focus=hover, initial_mode=mode)
                        passed, results, error, _ = journey(guest)
                        self.assertTrue(passed, (results, error))
                        self.assertEqual(guest.logins, expected)
                        self.assertEqual(guest.auth_attempts, [(user, "tuna") for _, user in expected])
                        self.assertEqual(guest.typed, [item for _, user in expected
                                                      for item in (("username", user), ("password", "tuna"))])
                        self.assertEqual(len(guest.pointer_events), 6)
                        self.assertEqual(max(len(ring) for ring in guest.root_views), min(4, count + 2) + 2)

    def test_tuna_login_screen_reaches_not_listed_for_every_cached_count_and_mode(self):
        """#1164: on Tuna's login screen the journey walks Down to the last
        row and Tabs to "Not listed?" instead of GNOME Shell's focus ring."""
        expected = [(1, "tunastd"), (1, "tunaadmin"), (1, "tunastd"), (1, "tunaadmin"),
                    (2, "tunastd"), (2, "tunaadmin")]
        for count in range(1, 5):
            for mode in ("list", "username", "password"):
                with self.subTest(cached_users=count, mode=mode):
                    guest = FakeGuest(tuna=True, cached_users=count, initial_mode=mode)
                    passed, results, error, _ = journey(guest)
                    self.assertTrue(passed, (results, error))
                    self.assertEqual(guest.logins, expected)
                    self.assertEqual(guest.auth_attempts, [(user, "tuna") for _, user in expected])
                    self.assertNotIn(("shift", "tab"), guest.key_calls)
                    self.assertNotIn(("up",), guest.key_calls)
                    self.assertEqual(guest.key_calls.count(("tab",)), len(expected))

    def test_no_key_is_sent_before_the_tuna_login_screen_is_shown(self):
        """marlin-vm-integration run 51176861530: the greeter ran for 5 s before
        its first frame, the walk to "Not listed?" was lost, and Return opened
        the first listed account."""
        guest = FakeGuest(tuna=True, shown_at=3.5)
        passed, results, error, _ = journey(guest)
        self.assertTrue(passed, (results, error))
        self.assertGreaterEqual(guest.pointer_times[0], 3.5)
        self.assertEqual({user for _, user in guest.logins}, set(fresh_accounts.JOURNEY_USERS))
        never = FakeGuest(tuna=True, shown_at=1e9)
        passed, _, error, _ = journey(never)
        self.assertFalse(passed)
        self.assertIn("greeter did not become ready", error)
        self.assertEqual(never.key_calls, [])

    def test_tuna_walk_misses_not_listed_on_gnome_shell_ring(self):
        """Falsification: the Tuna walk on GNOME Shell's ring lands on a user,
        never on Not listed, so the journey must choose by greeter kind."""
        guest = FakeGuest(cached_users=2)
        guest.mode, guest.focus = "list", 0
        for _ in range(fresh_accounts.TUNA_LIST_DOWN):
            guest.keys("down")
        guest.keys("tab")
        self.assertNotEqual(guest.focus_ring[guest.focus], "not-listed")

    def test_cached_list_grows_after_each_first_login_record(self):
        guest = FakeGuest(cached_users=2)
        passed, results, error, _ = journey(guest)
        self.assertTrue(passed, (results, error))
        self.assertEqual([len(ring) - 2 for ring in guest.root_views], [2, 3, 4, 4, 4, 4, 4, 4])
        self.assertEqual(guest.root_views[0], ("tuna-test", "tunaseeded", "not-listed", "a11y"))
        self.assertIn("tunastd", guest.root_views[1])
        self.assertIn("tunaadmin", guest.root_views[2])

    def test_unparked_hover_can_defeat_keyboard_navigation(self):
        guest = FakeGuest(cached_users=4, hover_focus=3)
        with mock.patch.object(guest, "cmd", return_value=None):
            passed, results, _, _ = journey(guest)
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-LOGIN-tunastd-first")
        self.assertNotEqual(guest.auth_attempts[0], ("tunastd", "tuna"))

    def test_legacy_tab_attempts_fail_real_focus_ring_for_each_role(self):
        # Substitute only the historical traversal; keep the actual Journey,
        # prompts, session/record/sudo gates and two-attempt limit.
        for count, failed_user in ((3, "tunastd"), (1, "tunaadmin")):
            with self.subTest(cached_users=count, failed_user=failed_user):
                guest = FakeGuest(cached_users=count)
                keys = guest.keys
                backward_tabs, attempt = 0, 0
                previous_logout = None

                def legacy_keys(*names):
                    nonlocal backward_tabs, attempt, previous_logout
                    if names == ("up",):
                        return
                    if names == ("shift", "tab"):
                        backward_tabs += 1
                        if backward_tabs % 2 == 0:
                            if guest.logged_out != previous_logout:
                                attempt, previous_logout = 0, guest.logged_out
                            attempt += 1
                            for _ in range(attempt):
                                keys("tab")
                        return
                    keys(*names)

                with mock.patch.object(guest, "keys", side_effect=legacy_keys):
                    passed, results, _, _ = journey(guest)
                self.assertFalse(passed)
                self.assertFailed(results, f"V-FRESH-LOGIN-{failed_user}-first")
                if failed_user == "tunaadmin":
                    self.assertTrue(results["V-FRESH-LOGIN-tunastd-first"][0])
                self.assertIn(("password", failed_user), guest.typed)
                self.assertNotEqual(guest.logins[-1][1], failed_user)

    def test_success_preserves_sleep_budget_including_qmp_chord_settles(self):
        guest = FakeGuest()
        passed, results, error, _ = journey(guest)
        self.assertTrue(passed, (results, error))
        self.assertEqual(guest.sleeps, [1, 1, 2, 2] * 6)
        self.assertEqual(guest.key_calls.count(("up",)), 30)
        self.assertEqual(guest.key_calls.count(("shift", "tab")), 12)
        self.assertNotIn(("tab",), guest.key_calls)
        self.assertAlmostEqual(guest.elapsed, 57.6)

    def test_rejected_login_keeps_two_sixty_second_attempts_and_ninety_second_trace(self):
        guest = FakeGuest(reject_login=True)
        passed, results, error, _ = journey(guest, gdm_trace=True)
        self.assertFalse(passed)
        self.assertIsNone(error)
        self.assertEqual(fresh_accounts.MAX_LOGIN_ATTEMPTS, 2)
        self.assertEqual(guest.auth_attempts, [("tunastd", "tuna")] * 2)
        self.assertEqual(len(guest.pointer_events), 2)
        self.assertEqual(len(guest.session_polls), 120)
        self.assertEqual(guest.sleeps, ([1, 1, 2, 2] + [1] * 60 + [1]) * 2)
        self.assertAlmostEqual(guest.elapsed, 141.2)
        self.assertEqual(TRACE.SECONDS, 90)
        start, stop = [when for _, when in guest.trace_times]
        self.assertAlmostEqual(stop - start, 69.45)
        self.assertLess(stop - start, TRACE.SECONDS)
        self.assertLess(stop, guest.pointer_times[1])
        self.assertIn("after 2 GDM attempts", results["V-FRESH-LOGIN-tunastd-first"][1])

    def test_positive_full_journey(self):
        guest = FakeGuest()
        passed, results, error, receipts = journey(guest)
        self.assertTrue(passed, (results, error))
        self.assertTrue(all(ok for ok, _ in results.values()), results)
        self.assertEqual(guest.logins, [(1, "tunastd"), (1, "tunaadmin"), (1, "tunastd"), (1, "tunaadmin"),
                                        (2, "tunastd"), (2, "tunaadmin")])
        retained = next(receipt["value"] for receipt in receipts if receipt["step"] == "reboot-state")
        for user in fresh_accounts.JOURNEY_USERS:
            self.assertEqual(fresh_accounts.parse_record(retained[user]["record"])["Session"], "tuna")

    def test_generic_credentials_wait_for_focused_username_and_password(self):
        guest = FakeGuest(native=False, username_delay=1, password_delay=2)
        passed, results, error, _ = journey(guest, login_timeout=10)
        self.assertTrue(passed, (results, error))
        self.assertEqual(guest.auth_attempts, [("tunastd", "tuna"), ("tunaadmin", "tuna")] * 3)
        self.assertEqual([kind for _, kind, _ in guest.sent], ["username", "password"] * 6)
        self.assertGreaterEqual(guest.sent[0][0], 1)
        self.assertGreaterEqual(guest.sent[1][0] - guest.sent[0][0], 2)

    def test_generic_greeter_without_prompt_receives_no_credentials(self):
        guest = FakeGuest(native=False, no_prompt=True)
        passed, results, _, _ = journey(guest, login_timeout=5)
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-LOGIN-tunastd-first")
        self.assertEqual(guest.sent, [])
        self.assertEqual(guest.auth_attempts, [])
        self.assertLess(guest.elapsed, 6)

    def test_generic_prompt_waits_share_one_login_deadline(self):
        guest = FakeGuest(native=False, username_delay=2, password_delay=4)
        passed, results, _, _ = journey(guest, login_timeout=5)
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-LOGIN-tunastd-first")
        self.assertEqual([text for _, _, text in guest.sent], ["tunastd"])
        self.assertEqual(guest.auth_attempts, [])
        self.assertLess(guest.elapsed, 6)


    def test_preseeded_record_is_not_record_free(self):
        passed, results, _, _ = journey(FakeGuest(records={"tunastd": "[User]\nSession=tuna\n"}))
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-RECORD-FREE-tunastd")
        self.assertNotIn("V-FRESH-LOGIN-tunastd-first", results)

    def test_sessionless_record_is_not_record_free(self):
        passed, results, _, _ = journey(FakeGuest(records={"tunaadmin": "[User]\nSystemAccount=false\n"}))
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-RECORD-FREE-tunaadmin")

    def test_control_must_be_seeded(self):
        guest = FakeGuest()
        del guest.records["tunaseeded"]
        passed, results, _, _ = journey(guest)
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-CONTROL")

    def test_missing_fixture_accounts(self):
        passed, results, _, _ = journey(FakeGuest(missing=("tunastd", "tunaseeded")))
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-RECORD-FREE-tunastd")
        self.assertFailed(results, "V-FRESH-CONTROL")

    def test_autologin_rejected(self):
        passed, results, _, _ = journey(FakeGuest(custom_conf=CONF + "AutomaticLoginEnable=True\n"))
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-RECORD-FREE-tunastd")

    def test_admin_group_swapped(self):
        passed, results, _, _ = journey(FakeGuest(groups={"tunastd": ["tunastd", "wheel"]}))
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-RECORD-FREE-tunastd")

    def test_gnome_fallback_session_fails(self):
        passed, results, _, _ = journey(FakeGuest(desktop=["gnome-session-b", "gnome-shell"]))
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-LOGIN-tunastd-first")

    def test_no_compositor_fails(self):
        passed, results, _, _ = journey(FakeGuest(desktop=["tuna-session"]))
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-LOGIN-tunastd-first")


    def test_failed_login_records_one_terminal_state(self):
        guest = FakeGuest(desktop=["tuna-session"])
        passed, results, _, receipts = journey(guest)
        self.assertFalse(passed)
        self.assertEqual(steps(receipts)[-2:], ["tunastd-first-session", "tunastd-first-failure-state"])
        self.assertEqual(receipts[-1]["value"]["user"], "tunastd")
        self.assertEqual(guest.logins, [(1, "tunastd")])
        self.assertNotIn("V-FRESH-RECORD-CREATED-tunastd", results)

    def test_no_session_records_one_terminal_state_without_new_attempts(self):
        guest = FakeGuest(reject_login=True)
        passed, results, _, receipts = journey(guest)
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-LOGIN-tunastd-first")
        self.assertEqual(guest.submitted, ["tunastd"] * fresh_accounts.MAX_LOGIN_ATTEMPTS)
        self.assertEqual(guest.state_calls, ["tunastd", "tunaadmin", "tunaseeded", "tunastd"])
        self.assertEqual(steps(receipts)[-1], "tunastd-first-failure-state")

    def test_record_not_created_fails(self):
        guest = FakeGuest(no_record=True)
        passed, results, _, receipts = journey(guest)
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-RECORD-CREATED-tunastd")
        names = steps(receipts)
        self.assertEqual(names[names.index("tunastd-first-session"):],
                         ["tunastd-first-session", "tunastd-first-state", "tunastd-first-sudo",
                          "tunastd-first-logout-greeter", "tunastd-first-logout", "tunastd-first-logout-state"])
        self.assertIsNone(receipts[-1]["value"]["record"])
        self.assertEqual(guest.logins, [(1, "tunastd")])

    def test_record_only_after_logout_still_fails_first_session_gate(self):
        guest = FakeGuest(record_on_logout=True)
        passed, results, _, receipts = journey(guest)
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-RECORD-CREATED-tunastd")
        names = steps(receipts)
        self.assertIsNone(receipts[names.index("tunastd-first-state")]["value"]["record"])
        self.assertIsNotNone(receipts[names.index("tunastd-first-logout-state")]["value"]["record"])
        self.assertEqual(guest.logins, [(1, "tunastd")])

    def test_failed_post_logout_diagnostic_changes_no_gate(self):
        passed, results, error, receipts = journey(FakeGuest(logout_state_error=True))
        self.assertTrue(passed, (results, error))
        self.assertTrue(all(ok for ok, _ in results.values()), results)
        names = steps(receipts)
        self.assertEqual(receipts[names.index("tunastd-first-logout-state")]["value"],
                         {"user": "tunastd", "error": "RuntimeError"})

    def test_failed_diagnostic_keeps_missing_record_failure(self):
        passed, results, error, receipts = journey(FakeGuest(no_record=True, logout_state_error=True))
        self.assertFalse(passed)
        self.assertIsNone(error)
        self.assertFailed(results, "V-FRESH-RECORD-CREATED-tunastd")
        self.assertEqual(receipts[-1], {"step": "tunastd-first-logout-state",
                                        "value": {"user": "tunastd", "error": "RuntimeError"}})

    def test_saved_gnome_session_fails(self):
        passed, results, _, _ = journey(FakeGuest(saved="[User]\nSession=gnome\n"))
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-SESSION-tunastd-first")

    def test_standard_sudo_fails(self):
        passed, results, _, _ = journey(FakeGuest(std_sudo=True))
        self.assertFalse(passed)
        self.assertFailed(results, "V-FRESH-SUDO-tunastd")

    def test_wheel_admin_denied_by_policy_fails_full_journey(self):
        guest = FakeGuest(sudo_allowed=())
        passed, results, error, receipts = journey(guest)
        self.assertFalse(passed)
        self.assertIsNone(error)
        self.assertIn("wheel", guest.groups["tunaadmin"])
        self.assertTrue(results["V-FRESH-LOGIN-tunaadmin-first"][0])
        self.assertFailed(results, "V-FRESH-SUDO-tunaadmin")
        sudo = next(receipt["value"] for receipt in receipts if receipt["step"] == "tunaadmin-first-sudo")
        self.assertEqual(sudo, {"user": "tunaadmin", "returncode": 1,
                                "policy_denied": True, "sudo_present": True})
        self.assertNotIn("V-FRESH-LOGIN-tunastd-second", results)

    def test_admin_without_sudo_fails(self):
        self.assertFalse(fresh_accounts.sudo_ok({"user": "tunaadmin", "returncode": 1, "policy_denied": True,
                                                 "sudo_present": True}, True)[0])
        # A wrong password or missing sudo is not a policy refusal.
        self.assertFalse(fresh_accounts.sudo_ok({"user": "tunastd", "returncode": 1, "policy_denied": False,
                                                 "sudo_present": True}, False)[0])
        self.assertFalse(fresh_accounts.sudo_ok({"user": "tunastd", "returncode": 1, "policy_denied": True,
                                                 "sudo_present": False}, False)[0])

    def test_session_surviving_logout_fails(self):
        passed, results, _, _ = journey(FakeGuest(stuck_session=True))
        self.assertFalse(passed)
        self.assertNotIn("V-FRESH-LOGIN-tunaadmin-first", results)

    def test_stale_greeter_is_not_a_reboot(self):
        passed, results, error, _ = journey(FakeGuest(stale_boot=True))
        self.assertFalse(passed)
        self.assertIn("reboot", error)
        self.assertNotIn("V-FRESH-REBOOT", results)


class NativePromptTreeTest(unittest.TestCase):
    """Exercise the actual guest traversal, not a copied/extracted source body."""

    @classmethod
    def setUpClass(cls):
        with mock.patch("pwd.getpwnam", return_value=SimpleNamespace(pw_uid=1001)):
            cls.probe = staticmethod(runpy.run_path(str(GUEST))["greeter_prompt_entries"])
        cls.api = SimpleNamespace(
            Role=SimpleNamespace(TEXT=61, ENTRY=79, PASSWORD_TEXT=40),
            StateType=SimpleNamespace(**{name: name for name in
                ("FOCUSED", "SHOWING", "VISIBLE", "EDITABLE", "SENSITIVE", "ENABLED")}))
        cls.ready = {"FOCUSED", "SHOWING", "VISIBLE", "EDITABLE", "SENSITIVE", "ENABLED"}

    class Node:
        def __init__(self, role=39, flags=(), children=(), hidden=False):
            self.role, self.flags, self.children = role, set(flags), list(children)
            self.hidden = hidden

        def clear_cache(self):
            pass

        def get_state_set(self):
            return SimpleNamespace(contains=self.flags.__contains__)

        def get_role(self):
            return self.role

        def get_child_count(self):
            if self.hidden:
                raise AssertionError("hidden actor subtree must not be enumerated")
            return len(self.children)

        def get_child_at_index(self, index):
            return self.children[index]

    def observe(self, root):
        return self.probe(root, self.api, lambda method, *args: method(*args))

    def test_hidden_actor_population_does_not_exhaust_prompt_budget(self):
        # Native GNOME: 1267 unique actors, but only 131 visited with SHOWING
        # pruning. Application metadata itself lacks SHOWING and VISIBLE.
        prompt = self.Node(role=61, flags=self.ready)
        for _ in range(10):
            prompt = self.Node(flags={"SHOWING", "VISIBLE"}, children=[prompt])
        hidden = self.Node(children=[self.Node() for _ in range(1200)], hidden=True)
        root = self.Node(role=75, children=[prompt, hidden])
        self.assertEqual(self.observe(root), ["username"])

    def test_actual_password_role_is_distinct(self):
        root = self.Node(role=75, children=[self.Node(role=40, flags=self.ready)])
        self.assertEqual(self.observe(root), ["password"])

    def test_hidden_or_insensitive_entry_never_becomes_ready(self):
        for missing in ("SHOWING", "VISIBLE", "EDITABLE", "FOCUSED", "SENSITIVE", "ENABLED"):
            with self.subTest(missing=missing):
                root = self.Node(role=75, children=[
                    self.Node(role=40, flags=self.ready - {missing}, hidden=missing == "SHOWING")])
                self.assertEqual(self.observe(root), [])

    def test_showing_scene_retains_original_node_bound(self):
        root = self.Node(role=75, children=[
            self.Node(flags={"SHOWING"}, children=[self.Node(flags={"SHOWING"}) for _ in range(511)])])
        with self.assertRaisesRegex(RuntimeError, "tree exceeds bound"):
            self.observe(root)

    def test_old_boot_read_precedes_one_request_and_new_connection(self):
        guest = FakeGuest()
        passed, results, error, _ = journey(guest)
        self.assertTrue(passed, (results, error))
        events = guest.transport_events
        request = events.index(("request_reboot", 1))
        self.assertEqual(events[request - 1:request + 4],
                         [("run", 1, "greeter"), ("request_reboot", 1), ("close", 1),
                          ("connect", 2), ("run", 2, "greeter")])
        self.assertEqual(guest.reboot_requests, 1)
        self.assertNotIn(("run", 1, "reboot"), events)
        self.assertNotIn(10, guest.sleeps)

    def test_transmission_without_a_new_boot_has_no_reboot_credit(self):
        guest = FakeGuest(no_actual_boot=True)
        passed, results, error, receipts = journey(guest)
        self.assertFalse(passed)
        self.assertIn("reboot: GDM greeter did not become ready", error)
        self.assertEqual(guest.reboot_requests, 1)
        self.assertEqual(guest.boot, 1)
        self.assertEqual(len(guest.connections), 2)
        self.assertEqual(len(guest.logins), 4)
        self.assertNotIn("V-FRESH-REBOOT", results)
        self.assertNotIn("reboot-state", steps(receipts))
        self.assertFalse(any("RECORD-KEPT" in name or name.endswith("-reboot") for name in results))

    def test_new_boot_without_ready_greeter_has_no_reboot_credit(self):
        guest = FakeGuest(unready_greeter=True)
        passed, results, error, receipts = journey(guest)
        self.assertFalse(passed)
        self.assertIn("reboot: GDM greeter did not become ready", error)
        self.assertEqual(guest.reboot_requests, 1)
        self.assertEqual(guest.boot, 2)
        self.assertEqual(len(guest.logins), 4)
        self.assertNotIn("V-FRESH-REBOOT", results)
        self.assertNotIn("reboot-state", steps(receipts))

    def test_reboot_send_error_propagates_without_observation_or_credit(self):
        guest = FakeGuest(reboot_send_error=True)
        passed, results, error, receipts = journey(guest)
        self.assertFalse(passed)
        self.assertEqual(error, "reboot send failed")
        self.assertEqual(guest.reboot_requests, 1)
        self.assertEqual(len(guest.connections), 1)
        self.assertEqual(guest.transport_events[-2:], [("request_reboot", 1), ("close", 1)])
        self.assertEqual(len(guest.logins), 4)
        self.assertNotIn("V-FRESH-REBOOT", results)
        self.assertNotIn("reboot-greeter", steps(receipts))
        self.assertNotIn("reboot-state", steps(receipts))

    def test_missing_or_empty_old_boot_id_refuses_request(self):
        for faults in ({"missing_old_boot_id": True}, {"old_boot_id": None},
                       {"old_boot_id": ""}, {"old_boot_id": "   "}):
            with self.subTest(faults=faults):
                guest = FakeGuest(**faults)
                passed, results, error, _ = journey(guest)
                self.assertFalse(passed)
                self.assertEqual(error, "reboot: missing pre-reboot boot ID")
                self.assertEqual(guest.reboot_requests, 0)
                self.assertEqual(len(guest.connections), 1)
                self.assertEqual(len(guest.logins), 4)
                self.assertNotIn("V-FRESH-REBOOT", results)

    def test_missing_or_empty_new_boot_id_is_not_reboot_proof(self):
        for boot_id in (None, ""):
            with self.subTest(boot_id=boot_id):
                guest = FakeGuest(new_boot_id=boot_id)
                passed, results, error, receipts = journey(guest)
                self.assertFalse(passed)
                self.assertIn("reboot: GDM greeter did not become ready", error)
                self.assertEqual(guest.boot, 2)
                self.assertEqual(len(guest.logins), 4)
                self.assertNotIn("V-FRESH-REBOOT", results)
                self.assertNotIn("reboot-state", steps(receipts))

    def test_each_missing_retained_record_blocks_both_postboot_logins(self):
        for user in fresh_accounts.JOURNEY_USERS:
            with self.subTest(user=user):
                guest = FakeGuest(missing_retained_record=(user,))
                passed, results, error, receipts = journey(guest)
                self.assertFalse(passed)
                self.assertIsNone(error)
                self.assertTrue(results["V-FRESH-REBOOT"][0])
                key = f"V-FRESH-RECORD-KEPT-{user}"
                self.assertIn(key, results)
                self.assertFalse(results[key][0], results[key][1])
                self.assertEqual(len(guest.logins), 4)
                retained = next(receipt["value"] for receipt in receipts if receipt["step"] == "reboot-state")
                self.assertIsNone(retained[user]["record"])
                self.assertNotIn("V-FRESH-LOGIN-tunastd-reboot", results)
                self.assertNotIn("V-FRESH-LOGIN-tunaadmin-reboot", results)

    def test_wrong_retained_session_blocks_both_postboot_logins(self):
        for user in fresh_accounts.JOURNEY_USERS:
            with self.subTest(user=user):
                guest = FakeGuest(retained_records={user: "[User]\nSession=gnome\n"})
                passed, results, error, _ = journey(guest)
                self.assertFalse(passed)
                self.assertIsNone(error)
                self.assertTrue(results["V-FRESH-REBOOT"][0])
                key = f"V-FRESH-RECORD-KEPT-{user}"
                self.assertIn(key, results)
                self.assertFalse(results[key][0], results[key][1])
                self.assertEqual(len(guest.logins), 4)
                self.assertNotIn("V-FRESH-LOGIN-tunastd-reboot", results)
                self.assertNotIn("V-FRESH-LOGIN-tunaadmin-reboot", results)


class GenericJourneyTest(unittest.TestCase):

    def test_saved_tuna_record_is_supported(self):
        passed, results, error, _ = journey(FakeGuest(native=False, write_record=True))
        self.assertTrue(passed, (results, error))

    def test_effective_session_must_be_tuna_in_both_modes(self):
        for native in (False, True):
            for session in ("", None, "gnome"):
                with self.subTest(native=native, session=session):
                    passed, results, _, _ = journey(FakeGuest(native=native, effective_session=session))
                    self.assertFalse(passed)
                    self.assertFalse(results["V-FRESH-SESSION-tunastd-first"][0])

    def test_effective_session_is_checked_on_each_login_in_both_modes(self):
        rounds = ("first", "first", "second", "second", "reboot", "reboot")
        for native in (False, True):
            for index, round_name in enumerate(rounds, 1):
                with self.subTest(native=native, login=index):
                    user = "tunastd" if index % 2 else "tunaadmin"
                    guest = FakeGuest(native=native, effective_by_login={index: "gnome"})
                    passed, results, _, _ = journey(guest)
                    self.assertFalse(passed)
                    self.assertFalse(results[f"V-FRESH-SESSION-{user}-{round_name}"][0])
                    self.assertEqual(len(guest.logins), index)

    def test_effective_session_must_reload_after_reboot_in_both_modes(self):
        for native in (False, True):
            with self.subTest(native=native):
                guest = FakeGuest(native=native, lost_session=True)
                passed, results, _, _ = journey(guest)
                self.assertFalse(passed)
                self.assertFalse(results["V-FRESH-SESSION-RELOADED-tunastd"][0])
                self.assertEqual(len(guest.logins), 4)

    def test_saved_gnome_session_fails_without_native_candidate(self):
        passed, results, _, _ = journey(FakeGuest(native=False, saved="[User]\nSession=gnome\n"))
        self.assertFalse(passed)
        self.assertFalse(results["V-FRESH-SESSION-tunastd-first"][0])



class NativeCandidateManifestTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.path = pathlib.Path(temporary.name) / "manifest.json"
        self.env = {"TUNA_VM_GDM_NATIVE_CANDIDATE": str(self.path),
                    "TUNA_VM_GDM_NATIVE_SOURCE_SHA": NATIVE_SOURCE}
        patcher = mock.patch.dict(os.environ, self.env, clear=True)
        patcher.start()
        self.addCleanup(patcher.stop)

    def load(self, value):
        self.path.write_text(json.dumps(value))
        return fresh_accounts.native_candidate()

    def test_valid_strict_identity(self):
        value = candidate_manifest()
        self.assertEqual(self.load(value), value)

    def test_absent_environment_is_the_unchanged_default(self):
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertIsNone(fresh_accounts.native_candidate())

    def test_each_environment_value_alone_or_empty_fails(self):
        self.path.write_text(json.dumps(candidate_manifest()))
        for environment in (
                {"TUNA_VM_GDM_NATIVE_CANDIDATE": str(self.path)},
                {"TUNA_VM_GDM_NATIVE_SOURCE_SHA": NATIVE_SOURCE},
                {"TUNA_VM_GDM_NATIVE_CANDIDATE": "", "TUNA_VM_GDM_NATIVE_SOURCE_SHA": NATIVE_SOURCE},
                {"TUNA_VM_GDM_NATIVE_CANDIDATE": str(self.path), "TUNA_VM_GDM_NATIVE_SOURCE_SHA": ""},
                {"TUNA_VM_GDM_NATIVE_CANDIDATE": "", "TUNA_VM_GDM_NATIVE_SOURCE_SHA": ""}):
            with self.subTest(environment=environment), mock.patch.dict(os.environ, environment, clear=True):
                with self.assertRaises(ValueError):
                    fresh_accounts.native_candidate()

    def test_expected_source_is_separately_pinned(self):
        value = candidate_manifest()
        for source in ("f" * 40, NATIVE_SOURCE.upper(), NATIVE_SOURCE[:-1], "../" + NATIVE_SOURCE):
            with self.subTest(source=source):
                os.environ["TUNA_VM_GDM_NATIVE_SOURCE_SHA"] = source
                value["source_commit"] = source
                with self.assertRaises(ValueError):
                    self.load(value)

    def test_schema_rejects_wrong_values_types_and_unsafe_paths(self):
        cases = [
            (("schema",), True), (("schema",), 1.0), (("schema",), "1"), (("schema",), 2),
            (("source_repository",), "elsewhere/packages"),
            (("source_commit",), "f" * 40), (("source_commit",), NATIVE_SOURCE.upper()),
            (("source_commit",), None), (("architecture",), "aarch64"), (("architecture",), ["x86_64"]),
            (("packages",), []), (("members",), None),
            (("packages", "gdm", "version"), "51.1.1-1"),
            (("packages", "libgdm", "version"), "51.1.1-1"),
            (("packages", "gdm", "file"), "../gdm-51.1.1-1.1-x86_64.pkg.tar.zst"),
            (("packages", "gdm", "file"), "/gdm-51.1.1-1.1-x86_64.pkg.tar.zst"),
            (("packages", "libgdm", "file"), "gdm-51.1.1-1.1-x86_64.pkg.tar.zst"),
            (("packages", "libgdm", "file"), "libgdm-51.1.1-1.1-x86_64.pkg.tar.zst/extra"),
            (("members", "/usr/bin/gdm", "package"), "libgdm"),
            (("members", "/usr/lib/libgdm.so.1.0.0", "package"), "gdm"),
        ]
        for field in (("packages", "gdm", "sha256"), ("packages", "libgdm", "sha256"),
                      ("members", "/usr/bin/gdm", "sha256"),
                      ("members", "/usr/lib/gdm-session-worker", "sha256"),
                      ("members", "/usr/lib/libgdm.so.1.0.0", "sha256")):
            cases.extend((field, invalid) for invalid in ("a" * 63, "a" * 65, "A" * 64, "z" * 64, 123, None))
        for field, invalid in cases:
            value = candidate_manifest()
            parent = value
            for key in field[:-1]:
                parent = parent[key]
            parent[field[-1]] = invalid
            with self.subTest(field=field, invalid=invalid), self.assertRaises(ValueError):
                self.load(value)

    def test_every_mapping_rejects_missing_and_unknown_fields(self):
        for field in ((), ("packages",), ("packages", "gdm"), ("packages", "libgdm"), ("members",),
                      ("members", "/usr/bin/gdm"), ("members", "/usr/lib/gdm-session-worker"),
                      ("members", "/usr/lib/libgdm.so.1.0.0")):
            for change in ("missing", "unknown"):
                value = candidate_manifest()
                parent = value
                for key in field:
                    parent = parent[key]
                if change == "missing":
                    del parent[next(iter(parent))]
                else:
                    parent["unapproved"] = "PRIVATE"
                with self.subTest(field=field, change=change), self.assertRaises(ValueError):
                    self.load(value)

    def test_member_paths_must_be_exact(self):
        for path in ("usr/bin/gdm", "/usr/bin/../bin/gdm", "/usr/bin/gdm/extra",
                     "/usr/bin/gdm\0", "/usr/lib/libgdm.so.1", "../../gdm"):
            value = candidate_manifest()
            value["members"][path] = value["members"].pop("/usr/bin/gdm")
            with self.subTest(path=path), self.assertRaises(ValueError):
                self.load(value)

    def test_malformed_duplicate_nonfinite_and_non_utf8_json(self):
        encoded = json.dumps(candidate_manifest()).encode()
        variants = [b"", b"{", b"[]", b"null", b"\xff", encoded + b" trailing",
                    encoded.replace(b'"schema": 1', b'"schema": 1, "schema": 1'),
                    encoded.replace(b'"version": "51.1.1-1.1"',
                                    b'"version": "51.1.1-1.1", "version": "51.1.1-1.1"', 1),
                    encoded.replace(b'"sha256": "' + b"c" * 64 + b'"',
                                    b'"sha256": "' + b"c" * 64 + b'", "sha256": "' + b"c" * 64 + b'"'),
                    encoded.replace(b'"schema": 1', b'"schema": NaN'),
                    encoded.replace(b'"schema": 1', b'"schema": Infinity')]
        for data in variants:
            self.path.write_bytes(data)
            with self.subTest(data=data[:80]), self.assertRaises(ValueError):
                fresh_accounts.native_candidate()

    def test_regular_file_size_bound_is_inclusive(self):
        data = json.dumps(candidate_manifest()).encode()
        self.path.write_bytes(data + b" " * (16 * 1024 - len(data)))
        self.assertEqual(fresh_accounts.native_candidate(), candidate_manifest())
        self.path.write_bytes(data + b" " * (16 * 1024 + 1 - len(data)))
        with self.assertRaises(ValueError):
            fresh_accounts.native_candidate()

    def test_symlink_directory_fifo_and_missing_file_are_rejected(self):
        target = self.path.with_name("target.json")
        target.write_text(json.dumps(candidate_manifest()))
        self.path.symlink_to(target)
        with self.assertRaises(ValueError):
            fresh_accounts.native_candidate()
        self.path.unlink()
        self.path.mkdir()
        with self.assertRaises(ValueError):
            fresh_accounts.native_candidate()
        self.path.rmdir()
        os.mkfifo(self.path)
        with self.assertRaises(ValueError):
            fresh_accounts.native_candidate()
        self.path.unlink()
        with self.assertRaises(OSError):
            fresh_accounts.native_candidate()

    def test_file_replacement_before_open_is_rejected(self):
        self.path.write_text(json.dumps(candidate_manifest()))
        original_open = os.open

        def replaced(path, flags):
            replacement = self.path.with_name("replacement.json")
            replacement.write_text(json.dumps(candidate_manifest()))
            replacement.replace(self.path)
            return original_open(path, flags)

        with mock.patch.object(fresh_accounts.os, "open", side_effect=replaced):
            with self.assertRaises(ValueError):
                fresh_accounts.native_candidate()

    def test_file_change_during_read_is_rejected(self):
        self.path.write_text(json.dumps(candidate_manifest()))
        original_fstat = os.fstat
        calls = []

        def changed(fd):
            calls.append(fd)
            if len(calls) == 2:
                self.path.write_text("{}")
            return original_fstat(fd)

        with mock.patch.object(fresh_accounts.os, "fstat", side_effect=changed):
            with self.assertRaises(ValueError):
                fresh_accounts.native_candidate()


class NativeCandidateJourneyTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.path = pathlib.Path(temporary.name) / "manifest.json"
        self.path.write_text(json.dumps(candidate_manifest()))
        self.env = {"TUNA_VM_GDM_NATIVE_CANDIDATE": str(self.path),
                    "TUNA_VM_GDM_NATIVE_SOURCE_SHA": NATIVE_SOURCE}

    def test_success_probes_once_after_greeter_before_input_and_preserves_full_journey(self):
        policy = candidate_policy()
        policy.update({"templates": "PRIVATE-GUEST-PAYLOAD", "owner": "PRIVATE-GUEST-PAYLOAD"})
        policy["packages"]["accountsservice"] = {"stdout": "PRIVATE-GUEST-PAYLOAD"}
        guest = FakeGuest(policy=policy)
        with mock.patch.dict(os.environ, {"PRIVATE_ENV": "PRIVATE-ENV-PAYLOAD"}):
            passed, results, error, receipts = journey(guest, candidate_env=self.env)
        self.assertTrue(passed, (results, error))
        self.assertTrue(results["V-FRESH-GDM-NATIVE-CANDIDATE"][0])
        self.assertEqual(guest.actions[:2], ["greeter", "gdm-policy"])
        self.assertEqual(guest.policy_calls, [(1, 0, 0)])
        self.assertEqual(guest.logins, [(1, "tunastd"), (1, "tunaadmin"), (1, "tunastd"), (1, "tunaadmin"),
                                       (2, "tunastd"), (2, "tunaadmin")])
        self.assertEqual(receipts[1], {"step": "preflight-gdm-native-candidate", "value": candidate_manifest()})
        self.assertEqual(receipts[2], {"step": "preflight-gdm-native-installed",
                                       "value": {"gdm": "51.1.1-1.1", "libgdm": "51.1.1-1.1"}})
        rendered = json.dumps((receipts, results))
        for private in ("PRIVATE-GUEST-PAYLOAD", "PRIVATE-ENV-PAYLOAD", str(self.path)):
            self.assertNotIn(private, rendered)

    def test_no_manifest_does_not_probe_or_add_candidate_gate_or_receipts(self):
        guest = FakeGuest(native=False, policy_error=True)
        passed, results, error, receipts = journey(guest)
        self.assertTrue(passed, (results, error))
        self.assertEqual(guest.policy_calls, [])
        self.assertNotIn("V-FRESH-GDM-NATIVE-CANDIDATE", results)
        self.assertFalse(any("gdm-native" in name for name in steps(receipts)))

    def test_invalid_admission_stops_before_probe_and_any_input(self):
        environments = [
            {"TUNA_VM_GDM_NATIVE_CANDIDATE": str(self.path)},
            {"TUNA_VM_GDM_NATIVE_SOURCE_SHA": NATIVE_SOURCE},
            dict(self.env, TUNA_VM_GDM_NATIVE_SOURCE_SHA="f" * 40),
        ]
        for environment in environments:
            guest = FakeGuest()
            passed, results, error, _ = journey(guest, candidate_env=environment)
            with self.subTest(environment=environment):
                self.assertFalse(passed)
                self.assertIsNone(error)
                self.assertFalse(results["V-FRESH-GDM-NATIVE-CANDIDATE"][0])
                self.assertEqual(guest.actions, ["greeter"])
                self.assertEqual(guest.input_calls, 0)
                self.assertFalse(guest.native_required)
        self.path.write_text('{"schema":1,"schema":1}')
        guest = FakeGuest()
        passed, results, error, receipts = journey(guest, candidate_env=self.env)
        self.assertFalse(passed)
        self.assertFalse(results["V-FRESH-GDM-NATIVE-CANDIDATE"][0])
        self.assertEqual(guest.actions, ["greeter"])
        self.assertEqual(guest.input_calls, 0)
        self.assertNotIn("preflight-gdm-native-candidate", steps(receipts))
        self.assertFalse(guest.native_required)

    def test_wrong_missing_truncated_or_failed_guest_pair_stops_before_input(self):
        policies = [None, {}, {"packages": None}, {"packages": {}}, {"packages": []}]
        for name in ("gdm", "libgdm"):
            for replacement in (
                    None, {"error": "PRIVATE-GUEST-PAYLOAD"},
                    {"returncode": 1, "stdout": f"{name} 51.1.1-1.1\n", "truncated": False},
                    {"returncode": False, "stdout": f"{name} 51.1.1-1.1\n", "truncated": False},
                    {"returncode": 0, "stdout": f"{name} 51.1.1-1.1\n", "truncated": True},
                    {"returncode": 0, "stdout": f"{name} 51.1.1-1.1\n", "truncated": 0},
                    {"returncode": 0, "stdout": f"{name} 51.1.1-1.1\n"},
                    {"returncode": 0, "stdout": f"{name} 51.1.1-1.1\n", "truncated": False, "error": "PRIVATE"},
                    {"returncode": 0, "stdout": f"{name} 51.1.1-1\n", "truncated": False},
                    {"returncode": 0, "stdout": f"{name} 51.1.1-1.1", "truncated": False},
                    {"returncode": 0, "stdout": f"{name} 51.1.1-1.1\nextra\n", "truncated": False},
                    {"returncode": 0, "stdout": "other 51.1.1-1.1\n", "truncated": False},
                    {"returncode": 0, "stdout": ["51.1.1-1.1"], "truncated": False}):
                policy = candidate_policy()
                policy["packages"][name] = replacement
                policies.append(policy)
            policy = candidate_policy()
            del policy["packages"][name]
            policies.append(policy)
        for policy in policies:
            guest = FakeGuest(policy=policy)
            passed, results, error, receipts = journey(guest, candidate_env=self.env)
            with self.subTest(policy=policy):
                self.assertFalse(passed)
                self.assertIsNone(error)
                self.assertFalse(results["V-FRESH-GDM-NATIVE-CANDIDATE"][0])
                self.assertEqual(guest.policy_calls, [(1, 0, 0)])
                self.assertEqual(guest.input_calls, 0)
                self.assertEqual(guest.state_calls, [])
                self.assertNotIn("PRIVATE", json.dumps((receipts, results)))
                self.assertFalse(guest.native_required)

    def test_guest_probe_exception_is_sanitized_and_not_retried(self):
        guest = FakeGuest(policy_error=True)
        passed, results, error, receipts = journey(guest, candidate_env=self.env)
        self.assertFalse(passed)
        self.assertIsNone(error)
        self.assertFalse(results["V-FRESH-GDM-NATIVE-CANDIDATE"][0])
        self.assertEqual(guest.policy_calls, [(1, 0, 0)])
        self.assertEqual(guest.input_calls, 0)
        self.assertNotIn("PRIVATE-GUEST-ERROR", json.dumps((receipts, results)))

    def test_correct_pair_cannot_manufacture_physical_record_pass(self):
        for faults in ({"no_record": True}, {"record_on_logout": True}):
            guest = FakeGuest(**faults)
            passed, results, error, receipts = journey(guest, candidate_env=self.env)
            with self.subTest(faults=faults):
                self.assertFalse(passed)
                self.assertIsNone(error)
                self.assertTrue(results["V-FRESH-GDM-NATIVE-CANDIDATE"][0])
                self.assertFalse(results["V-FRESH-RECORD-CREATED-tunastd"][0])
                self.assertNotIn("V-FRESH-REBOOT", results)
                self.assertEqual(guest.policy_calls, [(1, 0, 0)])
                self.assertEqual(guest.logins, [(1, "tunastd")])
                state = receipts[steps(receipts).index("tunastd-first-state")]["value"]
                self.assertIsNone(state["record"])

    def test_malformed_candidate_never_falls_back_to_generic_acceptance(self):
        self.path.write_text("false")
        guest = FakeGuest(native=False)
        passed, results, error, receipts = journey(guest, candidate_env=self.env)
        self.assertFalse(passed)
        self.assertIsNone(error)
        self.assertFalse(results["V-FRESH-GDM-NATIVE-CANDIDATE"][0])
        self.assertFalse(guest.native_required)
        self.assertEqual(guest.actions, ["greeter"])
        self.assertEqual(guest.input_calls, 0)
        self.assertEqual(guest.logins, [])
        self.assertEqual(steps(receipts), ["preflight-greeter"])

    def test_native_required_is_set_only_after_installed_pair_admission(self):
        guest = FakeGuest()
        with tempfile.TemporaryDirectory() as out, mock.patch.dict(os.environ, self.env, clear=True):
            run = fresh_accounts.Journey(guest, guest.connect, lambda value: value["ready"], out,
                                         lambda *args: None)
            original = guest.run

            def observe(action, *args):
                self.assertFalse(run.native_required)
                return original(action, *args)

            with mock.patch.object(guest, "run", side_effect=observe):
                self.assertTrue(run._native_preflight())
            self.assertTrue(run.native_required)
            run.agent.close()


GUEST_FUNCTIONS = {"fresh_state", "record_presence", "template_observation", "accounts_get",
                   "accounts_properties", "bounded_command", "gdm_version_major", "gdm_policy"}
GUEST_CONSTANTS = {"ACCOUNTS_TEMPLATE_DIRS", "ACCOUNTS_TEMPLATE_KINDS", "ACCOUNTS_TEMPLATE_KEYS",
                   "ACCOUNTS_TEMPLATE_BOUND", "ACCOUNTS_PROPERTIES", "ACCOUNTS_TIMEOUT_MS",
                   "GDM_POLICY_PACKAGES", "DIAGNOSTIC_OUTPUT_BOUND", "GDM_VERSION"}


def guest_scope(**overrides):
    """The guest's diagnostic functions with their imports and constants;
    the module itself needs the image's fixture user to import."""
    tree = ast.parse(GUEST.read_text())
    body = [node for node in tree.body if isinstance(node, ast.Import)
            or (isinstance(node, ast.FunctionDef) and node.name in GUEST_FUNCTIONS)
            or (isinstance(node, ast.Assign) and any(isinstance(target, ast.Name) and target.id in GUEST_CONSTANTS
                                                     for target in node.targets))]
    scope = {}
    exec(compile(ast.Module(body=body, type_ignores=[]), str(GUEST), "exec"), scope)
    scope.update(overrides)
    return scope


class FakeVariant:
    def __init__(self, signature, value):
        self.signature, self.value = signature, value

    def get_child_value(self, index):
        return self.value[index]

    def get_variant(self):
        return self

    def get_type_string(self):
        return self.signature

    def unpack(self):
        return self.value


class FakeGLibError(Exception):
    def __init__(self, remote=None, domain="g-io-error-quark", code=24):
        super().__init__("PRIVATE-MESSAGE")
        self.remote, self.domain, self.code = remote, domain, code


class FakeBus:
    """The system bus as AccountsService answers Properties.Get."""

    def __init__(self, replies, during_get=None):
        self.replies, self.during_get, self.calls = replies, during_get, []

    def call_sync(self, name, path, interface, method, parameters, reply_type, flags, timeout, cancellable):
        self.calls.append((name, path, interface, method, parameters.signature, parameters.value,
                           reply_type, flags))
        if self.during_get:
            self.during_get()
        reply = self.replies[parameters.value[1]]
        if isinstance(reply, Exception):
            raise reply
        return FakeVariant("(v)", (reply,))


def fake_gi(bus):
    def bus_get_sync(kind, cancellable):
        if isinstance(bus, Exception):
            raise bus
        assert kind == "system"
        return bus
    repository = types.ModuleType("gi.repository")
    repository.Gio = SimpleNamespace(bus_get_sync=bus_get_sync, BusType=SimpleNamespace(SYSTEM="system"),
                                     DBusCallFlags=SimpleNamespace(NO_AUTO_START="no-auto-start"),
                                     DBusError=SimpleNamespace(get_remote_error=lambda error: error.remote))
    repository.GLib = SimpleNamespace(Variant=FakeVariant, VariantType=lambda signature: signature,
                                      Error=FakeGLibError)
    gi = types.ModuleType("gi")
    gi.repository = repository
    return mock.patch.dict(sys.modules, {"gi": gi, "gi.repository": repository})


UNKNOWN_OBJECT = "org.freedesktop.DBus.Error.UnknownObject"


def unexported():
    return FakeBus({name: FakeGLibError(UNKNOWN_OBJECT) for name in ("Session", "SessionType", "Saved",
                                                                      "LocalAccount")})


def template_roots(root):
    return tuple(str(pathlib.Path(root, name)) for name in ("run", "etc", "usr-local-share", "usr-share"))


def write_template(root, index, kind, text):
    path = pathlib.Path(template_roots(root)[index], "accountsservice/user-templates", kind)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return path


class GuestStateTest(unittest.TestCase):
    """The guest probe itself reports a record exactly when the file exists,
    and its diagnostics never read as the persistence the gates require."""

    def probe(self, records, bus=None, templates=(), during_get=None, during_lookup=None):
        with tempfile.TemporaryDirectory() as root:
            users = pathlib.Path(root, "users")
            users.mkdir()
            conf = pathlib.Path(root, "custom.conf")
            conf.write_text(CONF)
            for name, text in records.items():
                (users / name).write_text(text)
            for index, kind, text in templates:
                write_template(root, index, kind, text)
            bus = unexported() if bus is None else bus
            if during_get is not None:
                bus.during_get = lambda: during_get(users)
            entry = SimpleNamespace(pw_uid=1001, pw_dir=root)
            calls = []

            def call(*args):
                calls.append(args)
                if args[0] == "id":
                    return "tunastd"
                if "FindUserByName" in args:
                    if during_lookup is not None:
                        during_lookup(users)
                    return json.dumps({"type": "o", "data": ["/org/freedesktop/Accounts/User1001"]})
                return json.dumps({"type": "s", "data": "tuna"})

            scope = guest_scope(pwd=SimpleNamespace(getpwnam=lambda name: entry), ACCOUNTS_RECORD_DIR=users,
                                GDM_CUSTOM_CONF=conf, call=call,
                                ACCOUNTS_TEMPLATE_DIRS=template_roots(root))
            with fake_gi(bus):
                state = scope["fresh_state"]("tunastd")
            self.probe_calls = calls
            json.dumps(state)  # The receipt must serialize.
        return state

    def test_absent_record(self):
        state = self.probe({})
        self.assertIsNone(state["record"])
        self.assertEqual(state["accounts"]["record_before"], {"present": False})
        self.assertEqual(state["accounts"]["record_after"], {"present": False})
        self.assertEqual(state["effective_session"], "tuna")

    def test_effective_session_uses_only_main_read_only_calls(self):
        self.probe({})
        self.assertEqual(self.probe_calls, [
            ("busctl", "--system", "--json=short", "call", "org.freedesktop.Accounts",
             "/org/freedesktop/Accounts", "org.freedesktop.Accounts", "FindUserByName", "s", "tunastd"),
            ("busctl", "--system", "--json=short", "get-property", "org.freedesktop.Accounts",
             "/org/freedesktop/Accounts/User1001", "org.freedesktop.Accounts.User", "Session"),
            ("id", "-nG", "tunastd")])

    def test_present_record_detected(self):
        state = self.probe({"tunastd": "[User]\nSystemAccount=false\n"})
        self.assertEqual(state["record"], "[User]\nSystemAccount=false\n")
        self.assertEqual(state["accounts"]["record_before"], {"present": True, "regular": True})
        self.assertFalse(fresh_accounts.record_free(state, False)[0])

    def test_absent_record_is_record_free(self):
        self.assertTrue(fresh_accounts.record_free(self.probe({}), False)[0])

    def test_effective_properties_are_exact_read_only_gets(self):
        bus = FakeBus({"Session": FakeVariant("s", ""), "SessionType": FakeVariant("s", "wayland"),
                       "Saved": FakeVariant("b", False),
                       "LocalAccount": FakeGLibError("org.freedesktop.Accounts.Error.Failed")})
        state = self.probe({}, bus=bus)
        self.assertEqual(state["accounts"]["effective"], {
            "object": "/org/freedesktop/Accounts/User1001",
            "properties": {"Session": {"value": ""}, "SessionType": {"value": "wayland"},
                           "Saved": {"value": False},
                           "LocalAccount": {"error": "org.freedesktop.Accounts.Error.Failed"}}})
        self.assertEqual(bus.calls, [
            ("org.freedesktop.Accounts", "/org/freedesktop/Accounts/User1001", "org.freedesktop.DBus.Properties",
             "Get", "(ss)", ("org.freedesktop.Accounts.User", name), "(v)", "no-auto-start")
            for name in ("Session", "SessionType", "Saved", "LocalAccount")])

    def test_unexported_object_is_an_error_not_an_empty_session(self):
        properties = self.probe({})["accounts"]["effective"]["properties"]
        self.assertEqual(properties, {name: {"error": UNKNOWN_OBJECT}
                                      for name in ("Session", "SessionType", "Saved", "LocalAccount")})
        self.assertNotIn("PRIVATE-MESSAGE", json.dumps(properties))

    def test_unavailable_bus_and_odd_replies_are_explicit(self):
        properties = self.probe({}, bus=FakeGLibError())["accounts"]["effective"]["properties"]
        self.assertEqual(set(properties), {"Session", "SessionType", "Saved", "LocalAccount"})
        self.assertTrue(all(value == {"error": "bus:FakeGLibError"} for value in properties.values()))
        bus = FakeBus({"Session": FakeGLibError(None, "g-io-error-quark", 24), "SessionType": TypeError("x"),
                       "Saved": FakeVariant("s", "true"), "LocalAccount": FakeVariant("b", True)})
        properties = self.probe({}, bus=bus)["accounts"]["effective"]["properties"]
        self.assertEqual(properties, {"Session": {"error": "g-io-error-quark:24"},
                                      "SessionType": {"error": "TypeError"},
                                      "Saved": {"error": "unexpected-type", "type": "s"},
                                      "LocalAccount": {"value": True}})

    def test_record_presence_brackets_property_collection(self):
        def create(users):
            (users / "tunastd").write_text("[User]\nSession=tuna\n")
        state = self.probe({}, bus=FakeBus({name: FakeVariant("s", "tuna") if name.startswith("Session")
                                            else FakeVariant("b", True)
                                            for name in ("Session", "SessionType", "Saved", "LocalAccount")}),
                           during_get=create)
        self.assertIsNone(state["record"])
        self.assertEqual(state["accounts"]["record_before"], {"present": False})
        self.assertEqual(state["accounts"]["record_after"], {"present": True, "regular": True})
        # Neither the later file nor Saved=true substitutes for the gate's record.
        self.assertFalse(fresh_accounts.record_created(state)[0])

    def test_physical_record_precedes_explicit_effective_session_lookup(self):
        def create(users):
            (users / "tunastd").write_text("[User]\nSession=tuna\n")

        state = self.probe({}, during_lookup=create)
        self.assertIsNone(state["record"])
        self.assertEqual(state["accounts"]["record_before"], {"present": False})
        self.assertEqual(state["accounts"]["record_after"], {"present": True, "regular": True})
        self.assertEqual(state["effective_session"], "tuna")
        self.assertTrue(fresh_accounts.session_state(state)[0])
        self.assertFalse(fresh_accounts.record_created(state)[0])

    def test_templates_follow_precedence_and_allowlist(self):
        state = self.probe({}, templates=(
            (1, "standard", "[User]\nSession=\nIcon=/var/home/ICON-MARK/face\nSession=tuna\n[Other]\nXSession=gnome\n"),
            (3, "standard", "[User]\nSession=tuna\n"),
            (3, "administrator", "[User]\nSessionType=wayland\nSystemAccount=false\n")))
        templates = state["accounts"]["templates"]
        standard, administrator = templates["standard"], templates["administrator"]
        self.assertEqual([candidate["present"] for candidate in standard["candidates"]], [False, True, False, True])
        self.assertTrue(standard["winner"].endswith("/etc/accountsservice/user-templates/standard"))
        self.assertEqual(standard["keys"], {"Session": ["", "tuna"], "SessionType": [], "XSession": [],
                                            "SystemAccount": []})
        self.assertEqual(standard["user_groups"], 1)
        self.assertTrue(administrator["winner"].endswith("/usr-share/accountsservice/user-templates/administrator"))
        self.assertEqual(administrator["keys"], {"Session": [], "SessionType": ["wayland"], "XSession": [],
                                                 "SystemAccount": ["false"]})
        self.assertNotIn("ICON-MARK", json.dumps(templates))

    def test_missing_templates_have_no_winner(self):
        templates = self.probe({})["accounts"]["templates"]
        for kind in ("standard", "administrator"):
            self.assertIsNone(templates[kind]["winner"])
            self.assertNotIn("keys", templates[kind])
            self.assertFalse(any(candidate["present"] for candidate in templates[kind]["candidates"]))


class GdmPolicyTest(unittest.TestCase):
    """The build diagnostic reproduces tuna-gdm-default-session.sh's choice."""

    def test_native_admission_reads_the_existing_policy_package_response(self):
        def command(argv):
            if argv[:2] == ["pacman", "-Q"]:
                version = "51.1.1-1.1" if argv[2] in ("gdm", "libgdm") else "23.13.9-1"
                stdout = f"{argv[2]} {version}\n".encode()
            elif argv[-1] == "--version":
                stdout = b"GDM 51.1.1\n"
            else:
                stdout = b""
            return {"returncode": 0, "stdout": stdout.decode(), "truncated": False}, stdout

        scope = guest_scope(bounded_command=command, template_observation=lambda kind: {})
        with mock.patch.object(shutil, "which", return_value="/usr/bin/gdm"):
            policy = scope["gdm_policy"]()
        self.assertEqual(fresh_accounts.native_installed_pair(policy),
                         {"gdm": "51.1.1-1.1", "libgdm": "51.1.1-1.1"})

    def test_version_parse_matches_the_helper(self):
        major = guest_scope()["gdm_version_major"]
        self.assertEqual(major(b"GDM 51.1.1\n", 0), 51)
        self.assertEqual(major(b"gdm3 50.0-1", 0), 50)
        self.assertEqual(major(b"GDM 51.1\0\n\n", 0), 51)
        self.assertIsNone(major(b"GDM 51.1.1\n", 1))
        self.assertIsNone(major(b"GDM 51.1.1\nwarning", 0))
        self.assertIsNone(major(b"GDM 51", 0))
        self.assertIsNone(major(b"", 0))

    def policy(self, script, gdm=True, pacman=True):
        with tempfile.TemporaryDirectory() as root:
            binaries = pathlib.Path(root, "bin")
            binaries.mkdir()
            real = pathlib.Path(root, "real/gdm-daemon")
            real.parent.mkdir()
            real.write_text(script)
            real.chmod(0o755)
            if gdm:
                (binaries / "gdm").symlink_to(real)
            if pacman:
                (binaries / "pacman").write_text('#!/bin/sh\necho "pacman $*"\n')
                (binaries / "pacman").chmod(0o755)
            write_template(root, 1, "standard", "[User]\nSession=\nIcon=/ICON-MARK\n")
            scope = guest_scope(ACCOUNTS_TEMPLATE_DIRS=template_roots(root))
            with mock.patch.dict(os.environ, {"PATH": f"{binaries}:{os.environ.get('PATH', '/usr/bin:/bin')}"}):
                result = scope["gdm_policy"](search_path=str(binaries))
            json.dumps(result)
            resolved = os.path.realpath(real)
        return result, str(binaries / "gdm"), resolved

    def test_capable_gdm_selects_empty_policy_with_provenance(self):
        result, binary, real = self.policy("#!/bin/sh\n# daemon/FallbackSession\necho 'GDM 51.1.1'\n")
        self.assertEqual((result["binary"], result["realpath"]), (binary, real))
        self.assertEqual(result["version"], {"returncode": 0, "stdout": "GDM 51.1.1\n", "truncated": False})
        self.assertEqual(result["version_major"], 51)
        self.assertEqual(result["fallback_literal"]["returncode"], 0)
        self.assertEqual(result["policy"], "empty")
        self.assertEqual(result["packages"]["libgdm"]["stdout"], "pacman -Q libgdm\n")
        self.assertEqual(result["owner"]["stdout"], f"pacman -Qo {real}\n")
        self.assertEqual(result["templates"]["standard"]["keys"]["Session"], [""])
        self.assertNotIn("ICON-MARK", json.dumps(result))

    def test_missing_capability_or_version_keeps_legacy(self):
        result = self.policy("#!/bin/sh\necho 'GDM 51.1.1'\n")[0]
        self.assertEqual((result["fallback_literal"]["returncode"], result["policy"]), (1, "legacy"))
        result = self.policy("#!/bin/sh\n# daemon/FallbackSession\necho 'GDM 50.3'\n")[0]
        self.assertEqual((result["version_major"], result["policy"]), (50, "legacy"))
        result = self.policy("#!/bin/sh\n# daemon/FallbackSession\necho 'GDM 51.1.1'\nexit 3\n")[0]
        self.assertEqual(result["version"]["returncode"], 3)
        self.assertEqual((result["version_major"], result["policy"]), (None, "legacy"))

    def test_absent_binary_and_tools_are_explicit(self):
        result = self.policy("", gdm=False, pacman=False)[0]
        self.assertEqual((result["binary"], result["realpath"]), (None, None))
        self.assertEqual(result["version"], {"error": "no-binary"})
        self.assertEqual(result["fallback_literal"], {"error": "no-binary"})
        self.assertEqual(result["owner"], {"error": "no-binary"})
        self.assertEqual(result["policy"], "legacy")
        self.assertTrue(all(set(value) in ({"error"}, {"returncode", "stdout", "truncated"})
                            for value in result["packages"].values()))

    def test_version_output_is_bounded(self):
        result = self.policy("#!/bin/sh\nprintf 'x%.0s' $(seq 1000)\n")[0]
        self.assertEqual(len(result["version"]["stdout"]), 256)
        self.assertTrue(result["version"]["truncated"])
        self.assertEqual(result["policy"], "legacy")


TRACE_PATH = ROOT / "packaging/marlin/vm-lane/tuna-vm-gdm-trace"
TRACE = SimpleNamespace(**runpy.run_path(str(TRACE_PATH)))


class GdmHeaderTraceTest(unittest.TestCase):
    def call(self, serial="7", member="SetSession", path=TRACE.OBJECT):
        return f"mc\t1.000001\t{serial}\t:1.20\torg.freedesktop.Accounts\t{path}\t{TRACE.INTERFACE}\t{member}"

    def test_only_target_setters_and_correlated_replies_survive(self):
        headers = TRACE.Headers()
        headers.add(self.call())
        headers.add(self.call(path="/org/freedesktop/Accounts/User1002"))
        headers.add(self.call(member="SetPassword"))
        headers.add("mr\t1.000002\t91\t:1.3\t:1.99\t7")
        headers.add("mr\t1.000003\t92\t:1.3\t:1.20\t7")
        headers.add(self.call(serial="8", member="SetSessionType"))
        headers.add("err\t1.000004\t93\t:1.3\t:1.20\t8")
        self.assertEqual([event["kind"] for event in headers.events], ["call", "return", "call", "error"])
        self.assertEqual([event["reply_serial"] for event in headers.events if "reply_serial" in event], [7, 8])
        self.assertEqual(headers.pending, {})

    def test_payload_lines_and_event_flood_are_discarded(self):
        headers = TRACE.Headers()
        for line in ('   string "PRIVATE-PASSWORD"', 'PRIVATE-ERROR-BODY', "method call payload"):
            headers.add(line)
        self.assertEqual(headers.events, [])
        for number in range(TRACE.EVENT_BOUND + 10):
            headers.add(self.call(serial=str(number)))
        self.assertEqual(len(headers.events), TRACE.EVENT_BOUND)
        self.assertNotIn("PRIVATE", json.dumps(headers.events))

    def test_worker_marker_projection_never_enables_debug(self):
        with tempfile.TemporaryDirectory() as root:
            proc = pathlib.Path(root, "123")
            proc.mkdir()
            (proc / "comm").write_text("gdm-session-wor\n")
            (proc / "cmdline").write_bytes(b"gdm-session-worker [pam/gdm-password]\0")
            executable = pathlib.Path(root, "gdm-session-worker")
            executable.touch()
            (proc / "exe").symlink_to(executable)
            private = "PRIVATE-CREDENTIAL"
            lines = [
                {"_PID": "123", "MESSAGE": "Gdm: GdmSessionWorker: saving account details for user tunastd"},
                {"_PID": "123", "MESSAGE": f"GdmSessionWorker: session name set to tuna {private}"},
                {"_PID": "999", "MESSAGE": "GdmSessionWorker: state SESSION_OPENED"},
            ]
            completed = (0, b"\n".join(json.dumps(row).encode() for row in lines))
            real_path = pathlib.Path
            run = mock.Mock(return_value=completed)
            with mock.patch.dict(TRACE.worker_markers.__globals__,
                                 {"pathlib": SimpleNamespace(Path=lambda path: real_path(root if path == "/proc" else path)),
                                  "bounded_journal": run}):
                result = TRACE.worker_markers(1000.0)
            self.assertEqual(result["markers"], [{"pid": 123, "marker": "saving-account-details"}])
            self.assertFalse(result["debug_enabled_by_probe"])
            self.assertNotIn(private, json.dumps(result))
            self.assertEqual(run.call_args.args[0][0], "journalctl")
            self.assertEqual(run.call_count, 1)

    def test_missing_worker_markers_are_inconclusive(self):
        with tempfile.TemporaryDirectory() as root:
            with mock.patch.dict(TRACE.worker_markers.__globals__,
                                 {"pathlib": SimpleNamespace(Path=lambda _: pathlib.Path(root))}):
                result = TRACE.worker_markers(1000.0)
        self.assertEqual(result["availability"], "unavailable-or-debug-disabled")
        self.assertEqual(result["markers"], [])
        self.assertFalse(result["debug_enabled_by_probe"])

    def test_journal_output_is_bounded_before_parsing(self):
        # Exercise the byte limit independently of host process scheduling.
        with mock.patch.dict(TRACE.bounded_journal.__globals__,
                             {"time": SimpleNamespace(monotonic=lambda: 0.0)}):
            status, output = TRACE.bounded_journal([sys.executable, "-c", "print('PRIVATE' * 20000)"])
        self.assertEqual((status, output), ("journal-output-bound", b""))

    def test_journal_deadline_discards_output_and_terminates_child(self):
        with mock.patch.dict(TRACE.bounded_journal.__globals__,
                             {"time": SimpleNamespace(monotonic=mock.Mock(side_effect=[0.0, 4.0]))}):
            status, output = TRACE.bounded_journal([sys.executable, "-c", "import time; time.sleep(60)"])
        self.assertEqual((status, output), ("journal-time-bound", b""))

    @unittest.skipUnless(all(shutil.which(name) for name in ("dbus-daemon", "dbus-monitor", "dbus-send")),
                         "private D-Bus test needs dbus tools")
    def test_real_profile_has_headers_and_correlated_error_but_no_argument(self):
        # An isolated bus, never the host's system bus or real AccountsService.
        daemon = subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        monitor = None
        try:
            address = daemon.stdout.readline().strip()
            monitor = subprocess.Popen(["dbus-monitor", "--address", address, "--profile", *TRACE.RULES],
                                       stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
            data = b""
            deadline = time.monotonic() + 3
            while b"#type\t" not in data and time.monotonic() < deadline:
                if select.select([monitor.stdout], [], [], 0.1)[0]:
                    data += os.read(monitor.stdout.fileno(), 4096)
            self.assertIn(b"#type\t", data)
            subprocess.run(["dbus-send", f"--bus={address}", "--print-reply", "--reply-timeout=1000",
                            "--dest=org.freedesktop.Accounts", TRACE.OBJECT,
                            f"{TRACE.INTERFACE}.SetSession", "string:PRIVATE-SESSION-ARGUMENT"],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=2, check=False)
            headers = TRACE.Headers()
            deadline = time.monotonic() + 3
            while not any(event["kind"] == "error" for event in headers.events) and time.monotonic() < deadline:
                if select.select([monitor.stdout], [], [], 0.1)[0]:
                    data += os.read(monitor.stdout.fileno(), 4096)
                    headers = TRACE.Headers()
                    for line in data.decode().splitlines():
                        headers.add(line)
            self.assertEqual([event["kind"] for event in headers.events], ["call", "error"])
            self.assertNotIn(b"PRIVATE-SESSION-ARGUMENT", data)
            self.assertNotIn(b"ServiceUnknown", data)  # No error name/body in profile mode.
        finally:
            if monitor is not None:
                monitor.terminate()
                monitor.wait(timeout=2)
                monitor.stdout.close()
            daemon.terminate()
            daemon.wait(timeout=2)
            daemon.stdout.close()


class AdminImagePolicyTest(unittest.TestCase):
    """Exercise the actual image helper and real parsers without PAM or root."""

    def setUp(self):
        self.assertIsNotNone(shutil.which("visudo"), "sudo's visudo is required for image-policy checks")
        self.assertIsNotNone(shutil.which("cvtsudoers"), "sudo's cvtsudoers is required for image-policy checks")
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = pathlib.Path(temporary.name)
        self.policy = self.root / "wheel-role.conf"
        self.sudoers = self.root / "sudoers"
        self.sudoers.write_bytes(b"# inherited configuration\nroot ALL=(ALL:ALL) ALL\n")
        ADMIN_POLICY["write_role"](self.policy)

    def rules(self, path):
        return ADMIN_POLICY["parse_policy"](path)["User_Specs"]

    def assert_password_role(self, rule):
        self.assertEqual(rule["User_List"], [{"usergroup": "wheel"}])
        self.assertEqual(rule["Host_List"], [{"hostname": "ALL"}])
        self.assertEqual(len(rule["Cmnd_Specs"]), 1)
        commands = rule["Cmnd_Specs"][0]
        self.assertEqual(commands["runasusers"], [{"username": "ALL"}])
        self.assertEqual(commands["runasgroups"], [{"usergroup": "ALL"}])
        self.assertIn({"authenticate": True}, commands["Options"])
        self.assertNotIn({"authenticate": False}, commands["Options"])
        self.assertEqual(commands["Commands"], [{"command": "ALL"}])

    def test_actual_image_role_is_global_wheel_with_required_password(self):
        rules = self.rules(self.policy)
        self.assertEqual(len(rules), 1)
        self.assert_password_role(rules[0])
        self.assertEqual(self.policy.stat().st_mode & 0o7777, 0o440)

    def test_earlier_role_preserves_a_later_inherited_bootc_exception(self):
        # The inherited rule is a parser fixture, not an assertion about the
        # prior guest's unobserved sudoers bytes.
        inherited = self.root / "inherited-bootc"
        inherited.write_text("%wheel ALL=(ALL) NOPASSWD: /usr/bin/bootc upgrade\n")
        self.sudoers.write_text(f"@include {json.dumps(str(inherited))}\n")
        rules = ADMIN_POLICY["include_role"](self.policy, self.sudoers)["User_Specs"]
        self.assertEqual(len(rules), 2)
        self.assert_password_role(rules[0])
        self.assertEqual(rules[1]["User_List"], [{"usergroup": "wheel"}])
        command = rules[1]["Cmnd_Specs"][0]
        self.assertIn({"authenticate": False}, command["Options"])
        self.assertEqual(command["Commands"], [{"command": "/usr/bin/bootc upgrade"}])

    def test_include_is_idempotent_and_preserves_inherited_bytes(self):
        original = self.sudoers.read_bytes()
        ADMIN_POLICY["include_role"](self.policy, self.sudoers)
        first = self.sudoers.read_bytes()
        ADMIN_POLICY["include_role"](self.policy, self.sudoers)
        self.assertEqual(self.sudoers.read_bytes(), first)
        self.assertTrue(first.endswith(original))
        rules = self.rules(self.sudoers)
        self.assertEqual(rules.count(self.rules(self.policy)[0]), 1)
        self.assert_password_role(rules[0])

    def test_misordered_explicit_include_is_rejected_without_rewrite(self):
        self.sudoers.write_text(f"root ALL=(ALL:ALL) ALL\n@include {json.dumps(str(self.policy))}\n")
        original = self.sudoers.read_bytes()
        with self.assertRaisesRegex(ValueError, "order"):
            ADMIN_POLICY["include_role"](self.policy, self.sudoers)
        self.assertEqual(self.sudoers.read_bytes(), original)

    def test_duplicate_explicit_include_is_rejected(self):
        directive = f"@include {json.dumps(str(self.policy))}\n"
        self.sudoers.write_text(directive * 2)
        with self.assertRaisesRegex(ValueError, "duplicates"):
            ADMIN_POLICY["include_role"](self.policy, self.sudoers)

    def test_legacy_include_duplicate_is_rejected_by_effective_parser(self):
        self.sudoers.write_text(f"#include {self.policy}\n")
        with self.assertRaisesRegex(ValueError, "first and unique"):
            ADMIN_POLICY["include_role"](self.policy, self.sudoers)
        # Real parsers expose both effective rules even though visudo's file
        # diagnostics track one filename. No source-text or log-count oracle.
        self.assertEqual(self.rules(self.sudoers).count(self.rules(self.policy)[0]), 2)

    def test_indirect_include_duplicate_is_rejected_by_effective_parser(self):
        bridge = self.root / "inherited-policy"
        bridge.write_text(f"@include {json.dumps(str(self.policy))}\n")
        self.sudoers.write_text(f"@include {json.dumps(str(bridge))}\n")
        with self.assertRaisesRegex(ValueError, "first and unique"):
            ADMIN_POLICY["include_role"](self.policy, self.sudoers)
        self.assertEqual(self.rules(self.sudoers).count(self.rules(self.policy)[0]), 2)

    def test_role_writer_refuses_symlink(self):
        target = self.root / "unchanged"
        target.write_bytes(b"unchanged")
        self.policy.unlink()
        self.policy.symlink_to(target)
        with self.assertRaisesRegex(ValueError, "symlink"):
            ADMIN_POLICY["write_role"](self.policy)
        self.assertEqual(target.read_bytes(), b"unchanged")

    def receipt(self):
        payload = self.root / "gdm-payload"
        payload.write_bytes(b"original GDM payload")
        digest = hashlib.sha256(payload.read_bytes()).hexdigest().encode()
        receipt = self.root / "shipped-payload.sha256"
        receipt.write_bytes(digest + b"  " + str(payload).encode() + b"\n")
        ADMIN_POLICY["include_role"](self.policy, self.sudoers)
        return payload, receipt

    def test_receipt_extension_is_idempotent_and_refuses_changed_policy(self):
        _, receipt = self.receipt()
        original = receipt.read_bytes()
        ADMIN_POLICY["record_policy"](receipt, self.policy, self.sudoers)
        first = receipt.read_bytes()
        self.assertTrue(first.startswith(original))
        ADMIN_POLICY["record_policy"](receipt, self.policy, self.sudoers)
        self.assertEqual(receipt.read_bytes(), first)
        self.sudoers.write_bytes(self.sudoers.read_bytes() + b"# external change\n")
        with self.assertRaisesRegex(ValueError, "recorded administrator policy changed"):
            ADMIN_POLICY["record_policy"](receipt, self.policy, self.sudoers)
        self.assertEqual(receipt.read_bytes(), first)

    def test_original_gdm_payload_change_cannot_be_hidden(self):
        payload, receipt = self.receipt()
        ADMIN_POLICY["record_policy"](receipt, self.policy, self.sudoers)
        original = receipt.read_bytes()
        payload.write_bytes(b"changed GDM payload")
        with self.assertRaises(subprocess.CalledProcessError):
            ADMIN_POLICY["record_policy"](receipt, self.policy, self.sudoers)
        self.assertEqual(receipt.read_bytes(), original)







if __name__ == "__main__":
    unittest.main()
