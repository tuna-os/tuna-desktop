#!/usr/bin/env python3
"""Protect the VM lane's suspend, end-session and power gates.

vm-boot-tests.py runs these too; CI runs that file.
"""
import importlib.machinery
import importlib.util
import io
import ast
import json
import os
import re
import shlex
import sys
import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch
from types import SimpleNamespace

loader = importlib.machinery.SourceFileLoader("vm_boot_lane", str(Path(__file__).resolve().parents[1] / "tuna-vm-lane"))
spec = importlib.util.spec_from_loader(loader.name, loader)
lane = importlib.util.module_from_spec(spec)
loader.exec_module(lane)
import vm_background_persist  # noqa: E402
import vm_custom_shortcuts  # noqa: E402
import vm_focus_persist  # noqa: E402
import vm_orca_persist  # noqa: E402
import vm_notify_persist  # noqa: E402
import vm_shell_gates  # noqa: E402
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tests"))
from test_vm_custom_shortcuts import Guest as FakeSettings  # noqa: E402


class S3AbsoluteDeadline(unittest.TestCase):
    def execute(self, phase, *, late_action=None, late_predicate=None, advance_action=None, deadline=5):
        source = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(source.read_text())
        lifecycle = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "run_lifecycle")
        inventory = next(n for n in lifecycle.body if isinstance(n, ast.FunctionDef) and n.name == "inventory")
        helpers = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in ("s3_remaining", "s3_observe")]
        needle = 'delayed-auth-state' if phase == 'admission' else 'sleep-auth-pending'
        loop = next(n for n in ast.walk(lifecycle) if isinstance(n, ast.While) and needle in ast.dump(n))
        now = [0.0]
        calls = []
        class Agent:
            def run(self, action, *args, **kwargs):
                calls.append((action, kwargs))
                if action == advance_action:
                    now[0] += 1
                if action == late_action:
                    now[0] = deadline
                if action == 'delayed-auth-state':
                    return {'real_pam_delay_running': True}
                if action == 'inventory':
                    return {'state': {'locked': True, 'auth_owner': {'epoch': 8}}}
                return {'helper_absent': True}
        def predicate(name, result):
            def run(*args):
                if name == late_predicate: now[0] = deadline
                return result
            return run
        with tempfile.TemporaryDirectory() as tmp:
            scope = dict(time=SimpleNamespace(monotonic=lambda:now[0], sleep=lambda d:now.__setitem__(0, now[0]+d)),
                         agent=Agent(), evidence=tmp, os=lane.os, json=json, deadline=deadline,
                         desktop={'pid':1,'start_ticks':2}, observation_index=0,
                         before={}, same_apps=predicate('same_apps', True),
                         sleep_auth_attempt=predicate('attempt', {'serial':9}),
                         sleep_auth_helper_observation=predicate('helper', {'helper':7}),
                         cancelled_sleep_auth_retirement=predicate('retirement', {'retired':True}),
                         read_text=lambda p:'actual serial', serial_path='serial', stale_auth_offset=0,
                         original_method={}, original_auth={}, stale_rejected=False,
                         record=lambda *args:None)
            exec(compile(ast.Module(body=helpers+[inventory], type_ignores=[]),str(source),'exec'),scope)
            try:
                exec(compile(ast.Module(body=[loop], type_ignores=[]),str(source),'exec'),scope)
            except RuntimeError as error:
                self.assertIn('deadline expired', str(error))
                return calls, False, Path(tmp,'sleep-auth-retirement.json').exists()
            return calls, True, Path(tmp,'sleep-auth-retirement.json').exists()

    def test_actual_admission_loop_clips_both_reads(self):
        calls, accepted, receipt = self.execute('admission')
        self.assertTrue(accepted)
        self.assertEqual([action for action,_ in calls], ['delayed-auth-state','inventory'])
        self.assertTrue(all(0 < kw['timeout'] <= 5 for _,kw in calls))
        self.assertFalse(receipt)

    def test_second_qga_operation_uses_recomputed_remaining_budget(self):
        for phase, action, budget in [('admission','delayed-auth-state',5), ('retirement','inventory',25)]:
            with self.subTest(phase=phase):
                calls,accepted,_ = self.execute(phase,advance_action=action,deadline=budget)
                self.assertTrue(accepted)
                self.assertEqual(calls[0][1]['timeout'],budget)
                self.assertEqual(calls[1][1]['timeout'],budget-1)

    def test_actual_admission_rejects_late_read_and_validation(self):
        for action in ('delayed-auth-state','inventory'):
            with self.subTest(action=action):
                _,accepted,_ = self.execute('admission',late_action=action)
                self.assertFalse(accepted)
        for name in ('same_apps','attempt','helper'):
            with self.subTest(predicate=name):
                _,accepted,_ = self.execute('admission',late_predicate=name)
                self.assertFalse(accepted)

    def test_actual_retirement_loop_clips_inventory_and_physical_reads(self):
        calls,accepted,receipt = self.execute('retirement',deadline=25)
        self.assertTrue(accepted); self.assertTrue(receipt)
        self.assertEqual([action for action,_ in calls], ['inventory','auth-retirement-state'])
        self.assertTrue(all(0 < kw['timeout'] <= 25 for _,kw in calls))

    def test_actual_retirement_rejects_late_read_or_matcher_before_receipt(self):
        for action in ('inventory','auth-retirement-state'):
            with self.subTest(action=action):
                _,accepted,receipt = self.execute('retirement',late_action=action,deadline=25)
                self.assertFalse(accepted); self.assertFalse(receipt)
        for name in ('same_apps','retirement'):
            with self.subTest(predicate=name):
                _,accepted,receipt = self.execute('retirement',late_predicate=name,deadline=25)
                self.assertFalse(accepted); self.assertFalse(receipt)


    def test_wake_reopens_qga_transport_before_first_resume_inventory(self):
        # PR runs 43385429967 et al. (guest Linux 7.3.4): the first post-wake
        # guest-exec acknowledgement never arrived. The real suspend statements
        # from system_wakeup to the first-resume inventory must reopen the
        # transport first, without any guest-exec in between.
        source = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        lifecycle = next(n for n in ast.parse(source.read_text()).body
                         if isinstance(n, ast.FunctionDef) and n.name == "run_lifecycle")
        check = next(n for n in lifecycle.body if isinstance(n, ast.FunctionDef) and n.name == "suspend_and_check")
        wake = next(i for i, n in enumerate(check.body) if "system_wakeup" in ast.dump(n))
        first = next(i for i, n in enumerate(check.body) if "first-resume" in ast.dump(n))
        events = []
        agent = SimpleNamespace(
            reopen_after_wake=lambda **kw: events.append(("reopen", kw)) or 2,
            run=lambda *a, **kw: events.append(("guest-exec", a)))
        with tempfile.TemporaryDirectory() as tmp:
            scope = dict(qmp=SimpleNamespace(cmd=lambda name, **kw: events.append(("qmp", name))),
                         agent=agent, evidence=tmp, label="", time=lane.time, os=lane.os, json=json,
                         inventory=lambda label: events.append(("inventory", label)) or {"state": {"locked": True}})
            exec(compile(ast.Module(body=check.body[wake:first + 1], type_ignores=[]), str(source), "exec"), scope)
            with open(os.path.join(tmp, "wake-transport.json")) as stream:
                receipt = json.load(stream)
        self.assertEqual(events, [("qmp", "system_wakeup"), ("reopen", {"timeout": 20, "attempt": 2}),
                                  ("inventory", "first-resume")])
        self.assertEqual(receipt["connections"], 2)
        self.assertIn("no guest-exec", receipt["scope"])


def suspend_menu_observation():
    """The power button monitors before the shell's Suspend row is pressed
    and after the wake: shell -> session manager (compositor 4242) -> logind,
    with older traffic below the mark."""
    earlier = {"index": 2, "member": "Suspend", "sender": ":1.9", "sender_pid": 9, "args": ["boolean false"]}
    mark = {"session_count": 5, "system_count": 3}
    return mark, {
        "session_count": 9, "system_count": 7,
        "owners": {"shell": [":1.20", 4300], "session_manager": [":1.5", 4242]},
        "end_session": [{"index": 1, "sender": ":1.8", "member": "Suspend", "args": [], "reply": None},
                        {"index": 6, "sender": ":1.20", "member": "Suspend", "args": [], "reply": None}],
        "dialog": [{"index": 3, "type": "method call", "member": "Open"}],
        "system": [earlier, {"index": 4, "member": "SuspendWithFlags", "sender": ":1.77", "sender_pid": 4242,
                             "args": ["uint64 16"]}],
        "prepare": [{"index": 5, "member": "PrepareForSleep", "args": ["boolean true"]},
                    {"index": 6, "member": "PrepareForSleep", "args": ["boolean false"]}]}


class SuspendMenuRequest(unittest.TestCase):
    """#1210: the unlocked suspend is the shell's Suspend row, carried to
    real logind by the compositor's session manager (V-SUSPEND-MENU)."""

    def judge(self, change=lambda observed: None):
        mark, observed = suspend_menu_observation()
        change(observed)
        return lane.suspend_menu_requested(observed, mark, 4242)

    def test_the_whole_chain_passes(self):
        chain = self.judge()
        self.assertEqual(chain["request"]["index"], 6)
        self.assertEqual(chain["logind"]["index"], 4)
        self.assertEqual(chain["prepare"]["index"], 5)

    def test_each_broken_link_fails(self):
        def logind(**fields):
            return lambda observed: observed["system"][-1].update(fields)
        def again(kind, **fields):
            return lambda observed: observed[kind].append({**observed[kind][-1], "index": 8, **fields})
        for name, change in (
                ("request not from the shell", lambda o: o["end_session"][-1].update(sender=":1.8")),
                ("no request", lambda o: o["end_session"].pop()),
                ("manager not the compositor", lambda o: o["owners"].update(session_manager=[":1.5", 999])),
                ("no manager", lambda o: o["owners"].update(session_manager=None)),
                ("no shell", lambda o: o["owners"].update(shell=None)),
                ("shell is the compositor", lambda o: o["owners"].update(shell=[":1.20", 4242])),
                ("logind called by another process", logind(sender_pid=77)),
                ("logind caller unknown", logind(sender_pid=None)),
                ("direct Suspend", logind(member="Suspend", args=["boolean false"])),
                ("inhibitors not skipped", logind(args=["uint64 0"])),
                ("logind never called", lambda o: o["system"].pop()),
                ("no PrepareForSleep", lambda o: o["prepare"].clear()),
                ("only the wake announced", lambda o: o["prepare"].pop(0)),
                ("PrepareForSleep before the call", lambda o: o["prepare"][0].update(index=3)),
                ("duplicate request", again("end_session")),
                ("second caller's request", again("end_session", sender=":1.8")),
                ("duplicate logind call", again("system")),
                ("another power call", again("system", member="PowerOff")),
                ("another session request", again("end_session", member="Reboot")),
                ("end-session dialog opened", again("dialog"))):
            with self.subTest(name):
                self.assertIsNone(self.judge(change))


class SleepDelayGate(unittest.TestCase):
    """G3: the unlocked desktop's logind sleep delay inhibitor, released
    only once the lock showed on every output."""
    UID = 1000
    RECORD = {"held": True, "prepared": 0, "released_locked": 0,
              "released_unlocked": 0, "overrun": 0}

    def row(self, **changes):
        return {"what": "sleep", "who": "Tuna Desktop", "why": "Tuna Desktop needs to lock the screen",
                "mode": "delay", "uid": self.UID, "pid": 4242, **changes}

    def snapshot(self, **state):
        return {"session_uid": self.UID,
                "state": {"locked": False, "sleep_delay": dict(self.RECORD), **state},
                "processes": [{"pid": 4242, "executable": "tuna-compositor"},
                              {"pid": 4300, "executable": "tuna-shell-gtk"}]}

    def test_held_needs_the_unlocked_record_and_the_compositor_delay_row(self):
        rows = [self.row(what="handle-power-key", mode="block", pid=77), self.row()]
        self.assertTrue(lane.sleep_delay_held(self.snapshot(), rows))
        self.assertTrue(lane.sleep_delay_held(self.snapshot(), [self.row(what="shutdown:sleep")]))
        for name, snapshot, listed in (
            ("locked", self.snapshot(locked=True), rows),
            ("record released", self.snapshot(sleep_delay={**self.RECORD, "held": False}), rows),
            ("published build without the record", self.snapshot(sleep_delay=None), rows),
            ("malformed count", self.snapshot(sleep_delay={**self.RECORD, "overrun": True}), rows),
            ("block mode", self.snapshot(), [self.row(mode="block")]),
            ("not sleep", self.snapshot(), [self.row(what="shutdown")]),
            ("other holder", self.snapshot(), [self.row(who="GNOME Shell")]),
            ("other pid", self.snapshot(), [self.row(pid=4300)]),
            ("other uid", self.snapshot(), [self.row(uid=0)]),
            ("nothing listed", self.snapshot(), []),
        ):
            with self.subTest(name):
                self.assertFalse(lane.sleep_delay_held(snapshot, listed))

    def test_released_locked_needs_one_release_on_a_shown_lock_and_a_retaken_inhibitor(self):
        after = {**self.RECORD, "prepared": 1, "released_locked": 1}
        self.assertTrue(lane.sleep_delay_released_locked(self.RECORD, after))
        for name, before, changed in (
            ("logind overran the delay", self.RECORD, {**after, "overrun": 1}),
            ("released unlocked", self.RECORD, {**after, "released_locked": 0, "released_unlocked": 1}),
            ("never released", self.RECORD, {**after, "released_locked": 0}),
            ("no sleep seen", self.RECORD, {**after, "prepared": 0}),
            ("two sleeps", self.RECORD, {**after, "prepared": 2, "released_locked": 2}),
            ("not taken again", self.RECORD, {**after, "held": False}),
            ("not held before", {**self.RECORD, "held": False}, after),
            ("missing record", self.RECORD, None),
        ):
            with self.subTest(name):
                self.assertFalse(lane.sleep_delay_released_locked(before, changed))

    def lifecycle_block(self):
        source = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        lifecycle = next(n for n in ast.parse(source.read_text()).body
                         if isinstance(n, ast.FunctionDef) and n.name == "run_lifecycle")
        body = lifecycle.body
        start = next(i for i, n in enumerate(body) if "sleep-delay-before" in ast.dump(n))
        end = next(i for i, n in enumerate(body) if i > start and "unlocked_again" in ast.dump(n)
                   and isinstance(n, ast.If))
        return source, body, start, end

    def test_the_unlocked_desktop_suspends_before_the_prelocked_stale_auth_sleep(self):
        _, body, start, end = self.lifecycle_block()
        unlocked = next(i for i, n in enumerate(body) if "V-SUSPEND-UNLOCKED" in ast.dump(n))
        prelocked = next(i for i, n in enumerate(body) if "delay-unlock" in ast.dump(n))
        self.assertLess(start, unlocked)
        self.assertLess(end, prelocked)

    def run_block(self, before_state, after_state, observed=None, menu_error=None, suspend_error=None):
        source, body, start, end = self.lifecycle_block()
        events, records = [], {}
        before = self.snapshot()
        mark, after_wake = suspend_menu_observation()
        replies = {"sleep-inhibitors": [{"inhibitors": [self.row()], "listing": "Tuna Desktop sleep delay"}],
                   "power-button-start": [{}], "power-button-stop": [{"action_restored": True}],
                   "power-button-observe": [mark, observed or after_wake]}
        unlocked = {**before, "state": {**before["state"], "locked": False}}
        def inventory(label):
            events.append(("inventory", label))
            return {**before, "state": {**before["state"], "sleep_delay": before_state}}
        def await_state(predicate, timeout=15, label=None):
            for state in ({**before, "state": {**before["state"], "locked": True, "sleep_delay": after_state}},
                          unlocked):
                if predicate(state):
                    events.append(("await", label))
                    return state
            raise RuntimeError("state never observed")
        def open_menu_row(qmp, agent, row):
            events.append(("menu-row", row))
            if menu_error:
                raise RuntimeError(menu_error)
        def suspend_and_check(label, test_id, request):
            events.append(("suspend", test_id))
            request()
            events.append(("woke", test_id))
            if suspend_error:
                raise RuntimeError(suspend_error)
        agent = SimpleNamespace(run=lambda action: events.append(("agent", action)) or replies[action].pop(0))
        with tempfile.TemporaryDirectory() as tmp:
            scope = dict(inventory=inventory, await_state=await_state, agent=agent, evidence=tmp,
                         os=lane.os, json=json, before=before,
                         same_apps=lambda old, new: old["processes"] == new["processes"],
                         sleep_delay_held=lane.sleep_delay_held,
                         sleep_delay_record=lane.sleep_delay_record,
                         sleep_delay_released_locked=lane.sleep_delay_released_locked,
                         record=lambda name, ok, detail: events.append(("record", name))
                         or records.__setitem__(name, ok),
                         suspend_and_check=suspend_and_check, open_power_menu_row=open_menu_row,
                         suspend_menu_requested=lane.suspend_menu_requested,
                         qmp=SimpleNamespace(keys=lambda *keys: events.append(("keys", keys)),
                                             type_text=lambda text: events.append(("type", text))),
                         time=SimpleNamespace(sleep=lambda _: None))
            try:
                exec(compile(ast.Module(body=body[start:end + 1], type_ignores=[]), str(source), "exec"), scope)
            finally:
                with open(os.path.join(tmp, "sleep-delay-before.json")) as stream:
                    self.assertEqual(json.load(stream)["sleep_delay"], before_state)
                self.events, self.records = events, records
                receipt = Path(tmp, "suspend-menu.json")
                self.receipt = json.loads(receipt.read_text()) if receipt.exists() else None
        return events, records

    def test_lifecycle_gates_the_unlocked_suspend_on_the_delay_record(self):
        after = {**self.RECORD, "prepared": 1, "released_locked": 1}
        events, records = self.run_block(dict(self.RECORD), after)
        self.assertEqual(records, {"V-SLEEP-DELAY-INHIBITOR": True, "V-SUSPEND-MENU": True,
                                   "V-SUSPEND-LOCKED-FRAME": True})
        # The menu row is the request: nothing asks the guest between it and
        # the wake, and the monitors are read and stopped only afterwards.
        self.assertEqual(events[:11], [
            ("inventory", "sleep-delay-before"), ("agent", "sleep-inhibitors"),
            ("record", "V-SLEEP-DELAY-INHIBITOR"), ("agent", "power-button-start"),
            ("suspend", "V-SUSPEND-UNLOCKED"), ("agent", "power-button-observe"), ("menu-row", "Suspend"),
            ("woke", "V-SUSPEND-UNLOCKED"), ("agent", "power-button-observe"), ("record", "V-SUSPEND-MENU"),
            ("agent", "power-button-stop")])
        self.assertEqual(self.receipt["mark"], suspend_menu_observation()[0])
        self.assertEqual(self.receipt["observed"], suspend_menu_observation()[1])
        self.assertEqual(self.receipt["stop"], {"action_restored": True})
        self.assertIn(("type", "tuna"), events)
        # The wake can leave the prompt open: Escape before the Enter that
        # raises the curtain, or that Enter submits an empty password.
        keys = [event for event in events if event[0] == "keys"]
        self.assertEqual(keys[:2], [("keys", ("esc",)), ("keys", ("ret",))])

    def test_a_failed_menu_suspend_is_recorded_and_always_stops_the_monitors(self):
        elsewhere = suspend_menu_observation()[1]
        elsewhere["system"][-1]["sender_pid"] = 77
        for name, faults, message in (
                ("menu never opened", {"menu_error": "the shell never showed quick settings"}, "quick settings"),
                ("suspend failed", {"suspend_error": "real suspend did not occur"}, "did not occur"),
                ("another caller", {"observed": elsewhere}, "Suspend row did not reach logind")):
            with self.subTest(name):
                with self.assertRaisesRegex(RuntimeError, message):
                    self.run_block(dict(self.RECORD), None, **faults)
                self.assertIs(self.records["V-SUSPEND-MENU"], False)
                self.assertEqual(self.events[-1], ("agent", "power-button-stop"))
                self.assertIn("mark", self.receipt)

    def test_suspend_request_is_the_callers_and_defaults_to_the_guest_agent(self):
        source = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        lifecycle = next(n for n in ast.parse(source.read_text()).body
                         if isinstance(n, ast.FunctionDef) and n.name == "run_lifecycle")
        check = next(n for n in lifecycle.body if isinstance(n, ast.FunctionDef) and n.name == "suspend_and_check")
        first = next(i for i, n in enumerate(check.body) if "suspend-request.json" in ast.dump(n)) - 1
        last = next(i for i, n in enumerate(check.body) if isinstance(n, ast.While))
        check.body = check.body[first:last + 1]
        for args, wanted in (((), ("agent", "suspend")),
                             (("unlocked-", "V-SUSPEND-UNLOCKED"), ("agent", "suspend")),
                             (("unlocked-", "V-SUSPEND-UNLOCKED", "menu"), ("menu",))):
            with self.subTest(args=args), tempfile.TemporaryDirectory() as tmp:
                events = []
                statuses = ["running", "suspended"]
                scope = dict(agent=SimpleNamespace(run=lambda action: events.append(("agent", action)) or {}),
                             qmp=SimpleNamespace(cmd=lambda name: events.append(("qmp", name))
                                                 or {"status": statuses.pop(0)}),
                             evidence=tmp, os=lane.os, json=json,
                             time=SimpleNamespace(monotonic=lambda: 0, sleep=lambda _: None))
                exec(compile(ast.Module(body=[check], type_ignores=[]), str(source), "exec"), scope)
                if args[2:]:
                    args = (*args[:2], lambda: events.append(("menu",)) or {})
                scope["suspend_and_check"](*args)
                self.assertEqual(events, [wanted, ("qmp", "query-status"), ("qmp", "query-status")])

    def test_no_inhibitor_means_no_suspend(self):
        with self.assertRaisesRegex(RuntimeError, "no compositor sleep delay inhibitor"):
            self.run_block({**self.RECORD, "held": False}, None)

    def test_overrun_fails_the_locked_frame_gate(self):
        after = {**self.RECORD, "prepared": 1, "overrun": 1}
        with self.assertRaisesRegex(RuntimeError, "sleep delay not released on a presented lock"):
            self.run_block(dict(self.RECORD), after)


class FakeEndSessionGuest:
    """A guest whose shell, session manager and logind answer the lane's
    physical keys the way #589 requires, unless `fault` breaks one link.
    It is the lane's QMP, guest agent and clock at once."""
    SHELL = [":1.20", 2000]
    MANAGER = [":1.5", 1000]
    QUICK = ["Take Screenshot", "Settings", "Lock", "Power Off Menu"]
    ROWS = ["Suspend", "Restart…", "Power Off…", "Log Out…"]
    TYPES = {"restart": 2, "power-off": 1, "log-out": 0}
    METHODS = {"restart": "Reboot", "power-off": "Shutdown", "log-out": "Logout"}
    ROW_CASE = {"Restart…": "restart", "Power Off…": "power-off", "Log Out…": "log-out"}
    TITLES = {"restart": "Restart", "power-off": "Power Off", "log-out": "Log Out"}
    COUNTDOWN = {"restart": "The system will restart automatically in {} seconds",
                 "power-off": "The system will power off automatically in {} seconds",
                 "log-out": "You will be logged out automatically in {} seconds"}

    def __init__(self, fault=None, logout_name="Proof Person"):
        self.fault, self.clock, self.pressed, self.frames = fault, 100.0, [], []
        self.quick = self.menu = False
        self.focus = 0
        self.messages, self.requests, self.system = [], [], []
        self.dialog = None
        self.compositor = 1000
        self.logout_name = logout_name
        path = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-shell-focus"
        loader = importlib.machinery.SourceFileLoader("fake_end_session_focus_policy", str(path))
        self.focus_policy = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.focus_policy)

    # The lane's clock.
    def monotonic(self):
        return self.clock

    def sleep(self, seconds):
        self.clock += seconds
        self.tick()

    # QMP.
    def cmd(self, name, **_):
        assert name == "query-status"
        return {"status": "shutdown" if self.fault == "vm-stopped" and self.dialog else "running"}

    def keys(self, *names, **_):
        self.pressed.append(names)
        self.clock += 0.2
        controls = self.focusable()
        if names == ("meta_l", "s"):
            self.quick, self.focus = True, 0
        elif names == ("tab",) and controls:
            self.focus = (self.focus + 1) % len(controls)
        elif names == ("esc",):
            if self.dialog:
                self.answer("Cancel")
            self.quick = self.menu = False
        elif names == ("ret",) and controls:
            label = self.dialog["focus"] if self.dialog else controls[self.focus]
            if self.dialog:
                self.answer(label)
            elif label == "Power Off Menu":
                self.menu = True
            elif label in self.ROW_CASE:
                self.quick = self.menu = False
                self.ask(self.ROW_CASE[label])

    # The shell, its session manager and logind.
    def message(self, **fields):
        fields["index"] = len(self.messages)
        self.messages.append(fields)
        return fields

    def ask(self, case):
        sender = ":1.99" if self.fault == "request-not-from-shell" else self.SHELL[0]
        request = self.message(kind="request", sender=sender, destination="org.gnome.SessionManager",
                               member=self.METHODS[case], args=["uint32 0"] if case == "log-out" else [],
                               reply=None)
        self.requests.append(request)
        if self.fault == "no-dialog":
            return
        seconds = 30 if self.fault == "short-countdown" else 60
        self.message(kind="dialog", type="method call", sender=self.MANAGER[0], destination="org.gnome.Shell",
                     member="Open", args=[f"uint32 {self.TYPES[case]}", "uint32 0", f"uint32 {seconds}"])
        self.dialog = {"case": case, "opened": self.clock,
                       "focus": self.TITLES[case] if self.fault == "cancel-unfocused" else "Cancel"}
        if case == "log-out":
            request["reply"] = ({"type": "error", "error_name": "org.freedesktop.DBus.Error.Failed"}
                                if self.fault == "logout-refused" else {"type": "method return", "error_name": None})

    def answer(self, label):
        case = self.dialog["case"]
        if label == "Cancel" and self.fault != "cancel-confirms":
            self.message(kind="dialog", type="signal", sender=self.SHELL[0], destination=None,
                         member="Canceled", args=[])
            if case != "log-out":
                self.requests[-1]["reply"] = {"type": "error", "error_name": lane.END_SESSION_CANCELLED}
        else:
            self.message(kind="dialog", type="signal", sender=self.SHELL[0], destination=None,
                         member="ConfirmedReboot", args=[])
            self.requests[-1]["reply"] = {"type": "method return", "error_name": None}
            self.system.append({"index": len(self.system), "member": "Reboot", "sender": self.MANAGER[0]})
        if self.fault == "session-replaced":
            self.compositor = 1001
        self.dialog = None

    def tick(self):
        if (self.fault == "logind-during-countdown" and self.dialog
                and self.clock - self.dialog["opened"] >= 5 and not self.system):
            self.system.append({"index": 0, "member": "RebootWithFlags", "sender": ":1.99"})

    def shown(self):
        # endSessionDialog.js: 60 for the first ten seconds, then steps of ten.
        if self.fault == "frozen-countdown":
            return 60
        left = 60 - int(self.clock - self.dialog["opened"])
        return left if left <= 10 else min(60, (left + 9) - (left + 9) % 10)

    def focusable(self):
        if self.dialog:
            return ["Cancel", self.TITLES[self.dialog["case"]]]
        if self.quick:
            rows = [row for row in self.ROWS if not (self.fault == "no-restart-row" and row == "Restart…")]
            return self.QUICK + (rows if self.menu else [])
        return []

    # The guest agent.
    def run(self, action, *arguments):
        self.clock += 0.3
        self.tick()
        if action == "shell-controls":
            focusable = self.focusable()
            focused = self.dialog["focus"] if self.dialog else (focusable[self.focus] if focusable else None)
            controls = [{"label": label, "role": "push button", "focused": label == focused, "active": True}
                        for label in focusable]
            if self.dialog:
                case = self.dialog["case"]
                name = "Wrong Person" if self.fault == "wrong-user" else self.logout_name
                title = "Log Out" if name is None else f"Log Out {name}"
                body = self.COUNTDOWN[case].format(self.shown())
                if case == "log-out":
                    if name is not None:
                        body = f"{name} will be logged out automatically in {self.shown()} seconds"
                    if self.fault == "generic-with-account":
                        title, body = "Log Out", self.COUNTDOWN[case].format(self.shown())
                    if self.fault == "wrong-title":
                        title = "Log Out Wrong Person"
                    if self.fault == "malformed-title":
                        title += ". Unsaved: diary.txt"
                    if self.fault == "malformed-countdown":
                        body += ". Unsaved: diary.txt"
                    controls.append({"label": title, "role": "label", "focused": False, "active": True})
                if self.fault != "no-countdown-label":
                    controls.append({"label": body, "role": "label", "focused": False, "active": True})
                controls = [record for node in controls
                            if (record := self.focus_policy.public_node(
                                node["label"], node["role"], True, node["focused"], node["active"],
                                end_session=True, logout_name=self.logout_name)) is not None]
            return {"public_controls": controls}
        assert action == "power-button-observe", action
        manager = [self.MANAGER[0], 3000] if self.fault == "manager-not-compositor" else self.MANAGER
        strip = lambda m: {key: value for key, value in m.items() if key != "kind"}
        return {"session_count": len(self.messages), "system_count": len(self.system),
                "end_session": [strip(m) for m in self.messages if m["kind"] == "request"],
                "dialog": [strip(m) for m in self.messages if m["kind"] == "dialog"],
                "system": list(self.system), "prepare": [], "preparing_for_shutdown": False,
                "owners": {"shell": self.SHELL, "session_manager": manager},
                "layers": ["tuna-shell-panel"] + ([lane.END_SESSION_LAYER] if self.dialog else [])}

    def identity(self):
        return {"session": "2", "compositor": [(self.compositor, 77)]}

    def frame(self, label):
        self.frames.append(label)


class ShellMenuEndSession(unittest.TestCase):
    """#589 on the installed image: Restart…, Power Off… and Log Out… from
    the shell's own power menu by physical keys, judged against the session
    manager's 60 s end-session dialog (V-RESTART-DIALOG, V-POWER-OFF-DIALOG,
    V-LOGOUT)."""

    def drive(self, name, fault=None, logout_name="Proof Person"):
        guest = FakeEndSessionGuest(fault, logout_name)
        with patch.object(lane, "time", guest):
            result = lane.end_session_menu_case(guest, guest, name, guest.identity, guest.frame)
        return guest, result

    def fails(self, name, fault, message):
        guest = FakeEndSessionGuest(fault)
        with patch.object(lane, "time", guest), self.assertRaisesRegex(RuntimeError, message):
            lane.end_session_menu_case(guest, guest, name, guest.identity, guest.frame)
        return guest

    def test_restart_and_power_off_open_the_60_s_dialog_hold_and_cancel(self):
        for name, method, kind in (("restart", "Reboot", 2), ("power-off", "Shutdown", 1)):
            with self.subTest(name=name):
                guest, result = self.drive(name)
                self.assertEqual(guest.pressed[0], ("meta_l", "s"))
                self.assertEqual(guest.pressed[-1], ("ret",), "Return on the focused Cancel")
                self.assertNotIn(("esc",), guest.pressed)
                self.assertEqual(result["opened"]["request"]["member"], method)
                self.assertEqual(result["opened"]["open"]["args"], [f"uint32 {kind}", "uint32 0", "uint32 60"])
                self.assertGreaterEqual(result["held_after"], 10, "held past the countdown's first step")
                self.assertEqual(result["reply"]["error_name"], lane.END_SESSION_CANCELLED)
                self.assertEqual(guest.system, [], "logind never asked")
                self.assertEqual(guest.frames, [f"end-session-{name}-dialog", f"end-session-{name}-held",
                                                f"end-session-{name}-cancelled"])

    def test_log_out_opens_the_dialog_and_is_left_to_its_countdown(self):
        guest, result = self.drive("log-out")
        self.assertEqual(result["opened"]["request"]["args"], ["uint32 0"])
        self.assertEqual(result["opened"]["open"]["args"], ["uint32 0", "uint32 0", "uint32 60"])
        self.assertEqual(result["reply"]["type"], "method return")
        self.assertIsNotNone(guest.dialog, "the countdown keeps running")
        self.assertNotIn(("esc",), guest.pressed)
        self.assertTrue(0 <= result["opened_at"] - guest.dialog["opened"] < 1)

    def test_log_out_personalized_and_service_unavailable_fallback(self):
        for name in ("Proof Person", "proof", "A.* (Test)", None):
            with self.subTest(name=name):
                guest, result = self.drive("log-out", logout_name=name)
                self.assertEqual(result["reply"]["type"], "method return")
                self.assertNotIn(("esc",), guest.pressed)
                self.assertIsNotNone(guest.dialog)

    def test_every_broken_link_fails_and_leaves_no_countdown_running(self):
        for name, fault, message in (
                ("restart", "no-restart-row", "power menu's rows"),
                ("restart", "no-dialog", "did not open"),
                ("restart", "short-countdown", "did not open"),
                ("power-off", "request-not-from-shell", "did not open"),
                ("power-off", "manager-not-compositor", "did not open"),
                ("restart", "no-countdown-label", "60 s countdown"),
                ("power-off", "cancel-unfocused", "Cancel focused"),
                ("restart", "frozen-countdown", "stepping to 50"),
                ("power-off", "logind-during-countdown", "did not hold"),
                ("restart", "vm-stopped", "did not hold"),
                ("log-out", "logout-refused", "Logout\\(0\\) failed"),
                ("log-out", "no-countdown-label", "60 s countdown"),
                ("log-out", "wrong-user", "60 s countdown"),
                ("log-out", "wrong-title", "60 s countdown"),
                ("log-out", "malformed-title", "60 s countdown"),
                ("log-out", "malformed-countdown", "60 s countdown"),
                ("log-out", "generic-with-account", "60 s countdown"),
                ("log-out", "cancel-unfocused", "Cancel focused"),
                ("log-out", "short-countdown", "did not open")):
            with self.subTest(fault=fault):
                guest = self.fails(name, fault, message)
                self.assertEqual(guest.pressed[-1], ("esc",), "Escape on every failure")
                self.assertIsNone(guest.dialog, "no countdown left running")

    def test_cancel_that_confirms_or_replaces_the_session_fails(self):
        guest = self.fails("restart", "cancel-confirms", "Cancel did not cancel")
        self.assertEqual(guest.system[0]["member"], "Reboot")
        self.fails("power-off", "session-replaced", "disturbed the session")

    def agent_observation(self, session_text, system_text="", pids=()):
        """The guest agent's own power_button_observe over dbus-monitor text."""
        import pathlib
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        wanted = {"dbus_monitor_messages", "power_button_observe", "END_SESSION_METHODS",
                  "POWER_BUTTON_LOGIND_CALLS", "POWER_BUTTON_LOGIND_PREPARE"}
        body = [node for node in ast.parse(source.read_text()).body
                if (isinstance(node, ast.FunctionDef) and node.name in wanted)
                or (isinstance(node, ast.Assign) and any(isinstance(target, ast.Name) and target.id in wanted
                                                         for target in node.targets))]
        with tempfile.TemporaryDirectory() as temp:
            temp = Path(temp)
            session, system = temp / "session.log", temp / "system.log"
            state, saved = temp / "state.json", temp / "saved.json"
            state.write_text(json.dumps({"layers": [{"namespace": lane.END_SESSION_LAYER}]}))
            saved.write_text(json.dumps({"session_monitor": os.getpid(), "system_monitor": os.getpid()}))
            system.write_text(system_text)
            session.write_text(session_text)
            owners = {"org.gnome.Shell": [":1.20", 2000], "org.gnome.SessionManager": [":1.5", 1000]}
            scope = {"json": json, "pathlib": pathlib, "POWER_BUTTON_SESSION_LOG": session,
                     "POWER_BUTTON_SYSTEM_LOG": system, "POWER_BUTTON_STATE": saved, "STATE": state,
                     "power_button_log": lambda path: scope["dbus_monitor_messages"](path.read_text()),
                     "system_bus_pid": dict(pids).get, "gsd_plugin_row": lambda plugin: {"ok": True},
                     "logind_inhibitors": lambda: [], "logind_preparing_for_shutdown": lambda: False,
                     "bus_owner": owners.get, "OWNER": SimpleNamespace(pw_name="tuna-test", pw_uid=1000)}
            exec(compile(ast.Module(body=body, type_ignores=[]), str(source), "exec"), scope)
            return scope["power_button_observe"]()

    def test_agent_observation_feeds_the_lane_from_dbus_monitor_text(self):
        """The guest agent's own power_button_observe parses dbus-monitor
        output into the end-session records the lane judges."""
        observed = self.agent_observation(
            "method call time=1.0 sender=:1.20 -> destination=org.gnome.SessionManager serial=12 "
            "path=/org/gnome/SessionManager; interface=org.gnome.SessionManager; member=Reboot\n"
            "method call time=1.1 sender=:1.5 -> destination=org.gnome.Shell serial=40 "
            "path=/org/gnome/SessionManager/EndSessionDialog; "
            "interface=org.gnome.SessionManager.EndSessionDialog; member=Open\n"
            "   uint32 2\n   uint32 0\n   uint32 60\n   array [\n   ]\n"
            "method return time=1.2 sender=:1.20 -> destination=:1.5 serial=41 reply_serial=40\n"
            "signal time=9.0 sender=:1.20 -> destination=(null destination) serial=42 "
            "path=/org/gnome/SessionManager/EndSessionDialog; "
            "interface=org.gnome.SessionManager.EndSessionDialog; member=Canceled\n"
            f"error time=9.1 sender=:1.5 -> destination=:1.20 error_name={lane.END_SESSION_CANCELLED} "
            "reply_serial=12\n   string \"Operation was cancelled\"\n")
        case = lane.END_SESSION_CASES["restart"]
        mark = {"session_count": 0, "system_count": 0}
        opened = lane.end_session_opened(observed, mark, case, 1000)
        self.assertIsNotNone(opened)
        self.assertEqual(lane.end_session_reply(observed, opened)["error_name"], lane.END_SESSION_CANCELLED)
        self.assertEqual(observed["shutdowns"], [], "the power key's Shutdown records stay separate")
        # Controls: another case, a compositor that is not the manager and a
        # mark after the request all see nothing.
        self.assertIsNone(lane.end_session_opened(observed, mark, lane.END_SESSION_CASES["power-off"], 1000))
        self.assertIsNone(lane.end_session_opened(observed, mark, case, 999))
        self.assertIsNone(lane.end_session_opened(observed, {"session_count": 1, "system_count": 0}, case, 1000))

    def test_agent_observation_reports_the_menu_suspend_from_dbus_monitor_text(self):
        """The agent's Suspend records, session bus and system bus, satisfy
        V-SUSPEND-MENU's judge."""
        observed = self.agent_observation(
            "method call time=1.0 sender=:1.20 -> destination=org.gnome.SessionManager serial=12 "
            "path=/org/gnome/SessionManager; interface=org.gnome.SessionManager; member=Suspend\n",
            "method call time=1.1 sender=:1.77 -> destination=org.freedesktop.login1 serial=5 "
            "path=/org/freedesktop/login1; interface=org.freedesktop.login1.Manager; member=SuspendWithFlags\n"
            "   uint64 16\n"
            "signal time=1.2 sender=:1.3 -> destination=(null destination) serial=90 "
            "path=/org/freedesktop/login1; interface=org.freedesktop.login1.Manager; member=PrepareForSleep\n"
            "   boolean true\n", {":1.77": 1000})
        mark = {"session_count": 0, "system_count": 0}
        self.assertIsNotNone(lane.suspend_menu_requested(observed, mark, 1000))
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        rules = next(node for node in ast.parse(source.read_text()).body if isinstance(node, ast.Assign)
                     and node.targets[0].id == "POWER_BUTTON_SESSION_RULES")
        self.assertIn("END_SESSION_METHODS", ast.dump(rules), "the session monitor follows the same methods")

    def test_focus_helper_reports_countdown_labels_only_in_end_session_mode(self):
        path = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-shell-focus"
        loader = importlib.machinery.SourceFileLoader("end_session_focus_policy", str(path))
        module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(module)
        countdown = "The system will restart automatically in 60 seconds"
        self.assertEqual(module.public_node(countdown, "label", True, False, True, end_session=True),
                         {"label": countdown, "role": "label", "focused": False, "active": True})
        self.assertIsNotNone(module.public_node("You will be logged out automatically in 1 second", "label",
                                                True, False, True, end_session=True))
        self.assertIsNotNone(module.public_node("Restart…", "push button", True, True, True, end_session=True))
        # Controls: the default mode, private label text, a hidden dialog and
        # another role keep nothing.
        self.assertIsNone(module.public_node(countdown, "label", True, False, True))
        self.assertIsNone(module.public_node("Restart…", "push button", True, True, True))
        self.assertIsNone(module.public_node("Meeting notes from Alice", "label", True, False, True,
                                             end_session=True))
        self.assertIsNone(module.public_node(countdown + ". Unsaved: diary.txt", "label", True, False, True,
                                             end_session=True))
        self.assertIsNone(module.public_node(countdown, "label", False, False, True, end_session=True))
        self.assertIsNone(module.public_node(countdown, "push button", True, False, True, end_session=True))

    def test_accounts_service_personalization_is_exact_and_private(self):
        path = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-shell-focus"
        loader = importlib.machinery.SourceFileLoader("end_session_accounts_policy", str(path))
        module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(module)
        for properties, expected in (
                ({"RealName": "Proof Person", "UserName": "proof"}, "Proof Person"),
                ({"RealName": "", "UserName": "proof"}, "proof"),
                ({"RealName": "", "UserName": ""}, "login"),
                ({"RealName": "A.* (Test)", "UserName": "proof"}, "A.* (Test)"),
                (None, None)):
            with self.subTest(properties=properties):
                calls = []
                def query(path, interface, method, signature, arguments):
                    calls.append((path, interface, method, signature, arguments))
                    if properties is None:
                        return None
                    return ("/org/freedesktop/Accounts/User1000",) if method == "FindUserByName" else (properties,)
                actual = module.accounts_logout_name(query, "login")
                self.assertEqual(actual, expected)
                self.assertEqual(calls[0], ("/org/freedesktop/Accounts", "org.freedesktop.Accounts",
                                           "FindUserByName", "(s)", ("login",)))
                if properties is not None:
                    self.assertEqual(calls[1], ("/org/freedesktop/Accounts/User1000",
                                               "org.freedesktop.DBus.Properties", "GetAll", "(s)",
                                               ("org.freedesktop.Accounts.User",)))
                prefix = "You" if actual is None else actual
                title = "Log Out" if actual is None else f"Log Out {actual}"
                def node(text):
                    return module.public_node(text, "label", True, False, True,
                                              end_session=True, logout_name=actual)
                self.assertEqual(node(title)["label"], "Log Out")
                for seconds, unit in ((60, "seconds"), (50, "seconds"), (1, "second")):
                    text = f"{prefix} will be logged out automatically in {seconds} {unit}"
                    record = node(text)
                    self.assertEqual(record["label"],
                                     f"You will be logged out automatically in {seconds} {unit}")
                    self.assertIsNone(module.public_node(text, "label", True, False, True,
                                                         logout_name=actual))
                for text in ("Log Out Wrong Person",
                             "Wrong Person will be logged out automatically in 60 seconds",
                             title + ". Unsaved: diary.txt",
                             f"{prefix} will be logged out automatically in 60 seconds. diary.txt",
                             f"{prefix} will be logged out automatically in 060 seconds",
                             "Log Out Axyz (Test)"):
                    self.assertIsNone(node(text), text)
                if actual is not None:
                    self.assertIsNone(node("Log Out"))
                    self.assertIsNone(node("You will be logged out automatically in 60 seconds"))
        # User lookup succeeded, but unavailable account properties still mean
        # the generic not-loaded fallback, not a fabricated username.
        self.assertIsNone(module.accounts_logout_name(
            lambda path, interface, method, signature, arguments:
                ("/org/freedesktop/Accounts/User1000",) if method == "FindUserByName" else None,
            "login"))

    def test_canonical_logout_receipts_require_title_and_exact_countdown(self):
        case = lane.END_SESSION_CASES["log-out"]
        title = {"label": "Log Out", "role": "label", "focused": False, "active": True}
        def countdown(text):
            return {"label": text, "role": "label", "focused": False, "active": True}
        valid = countdown("You will be logged out automatically in 60 seconds")
        self.assertTrue(lane.countdown_showing([title, valid], case, 60))
        self.assertFalse(lane.countdown_showing([valid], case, 60))
        for text in ("You will be logged out automatically in 59 seconds",
                     "You will be logged out automatically in 60 second",
                     "Wrong Person will be logged out automatically in 60 seconds",
                     valid["label"] + ". diary.txt"):
            self.assertFalse(lane.countdown_showing([title, countdown(text)], case, 60))


def lifecycle_functions(*wanted, **scope):
    """The guest agent's own top-level functions and constants `wanted`."""
    source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
    body = [node for node in ast.parse(source.read_text()).body
            if (isinstance(node, ast.FunctionDef) and node.name in wanted)
            or (isinstance(node, ast.Assign) and any(isinstance(target, ast.Name) and target.id in wanted
                                                     for target in node.targets))]
    exec(compile(ast.Module(body=body, type_ignores=[]), str(source), "exec"), scope)
    return scope


class FakeSessionBus:
    """The compositor's session manager as Gio reaches it (session_manager.rs):
    GetInhibitors lists the held inhibitors alone. A client's refusal is an
    Inhibitor object only EndSessionDialog.Open names, exported while its
    dialog is open; GetClientId is not set on a held one."""
    MANAGER, INHIBITOR = "org.gnome.SessionManager", "/org/gnome/SessionManager/Inhibitor"

    def __init__(self, held=(), refusals=()):
        self.held, self.refusals = dict(held), dict(refusals)

    def call_sync(self, name, path, interface, method, *_):
        assert name == self.MANAGER, name
        if method == "GetInhibitors":
            assert (path, interface) == ("/org/gnome/SessionManager", self.MANAGER)
            value = list(self.held)
        else:
            assert interface == f"{self.MANAGER}.Inhibitor", interface
            row = {**self.held, **self.refusals}.get(path, {})
            if method not in row:
                raise FakeGLibError(f"{method} on {path}")
            value = row[method]
        return SimpleNamespace(unpack=lambda: (value,))

    def observe(self, client_path, events, paths):
        """The guest agent's end_session_client_observe, its probe included,
        run against this bus."""
        import contextlib
        import io
        import re
        bus = self
        gio = SimpleNamespace(BusType=SimpleNamespace(SESSION=2), DBusCallFlags=SimpleNamespace(NONE=0),
                              bus_get_sync=lambda *_: bus)
        glib = SimpleNamespace(Error=FakeGLibError, VariantType=SimpleNamespace(new=str))
        repository = SimpleNamespace(Gio=gio, GLib=glib)

        def call(executable, flag, script, *arguments, user=False):
            assert (executable, flag, user) == (sys.executable, "-c", True)
            printed = io.StringIO()
            modules = {"gi": SimpleNamespace(repository=repository), "gi.repository": repository}
            with patch.dict(sys.modules, modules), patch.object(sys, "argv", ["-c", *arguments]), \
                    contextlib.redirect_stdout(printed):
                exec(compile(script, "end-session-client-probe", "exec"), {"__name__": "__main__"})
            return printed.getvalue()
        with tempfile.TemporaryDirectory() as temp:
            state, log = Path(temp) / "state.json", Path(temp) / "client.log"
            state.write_text(json.dumps({"pid": 1, "client_path": client_path, "existing_clients": []}))
            log.write_text("".join(json.dumps(event) + "\n" for event in events))
            return lifecycle_functions(
                "end_session_client_observe", "SESSION_INHIBITOR_PATH", json=json, re=re, sys=sys, call=call,
                END_SESSION_CLIENT_STATE=state, END_SESSION_CLIENT_LOG=log)["end_session_client_observe"](*paths)


class FakeGLibError(Exception):
    """GLib.Error, as the probe catches it."""


class FakeProofGuest(FakeEndSessionGuest):
    """FakeEndSessionGuest with the #1210 fixtures: a client that refuses
    QueryEndSession beside the session's own, and the AccountsService name."""
    CLIENTS = ["/org/gnome/SessionManager/Client1", "/org/gnome/SessionManager/Client2"]
    PROOF = "/org/gnome/SessionManager/Client9"
    HELD, REFUSAL = f"{FakeSessionBus.INHIBITOR}3", f"{FakeSessionBus.INHIBITOR}4"

    def __init__(self, fault=None):
        super().__init__(fault)
        self.bus = FakeSessionBus({self.HELD: {"GetAppId": "other", "GetReason": "busy", "GetFlags": 1}})
        self.names, self.events, self.client = [], [], False
        self.other_user, self.other, self.avatar = [], None, False

    def ask(self, case):
        if self.client:
            # The request first, then the round, then Open.
            fault, self.fault = self.fault, "no-dialog"
            super().ask(case)
            self.fault = fault
            for path in [*self.CLIENTS, self.PROOF]:
                if fault != "client-not-asked" or path != self.CLIENTS[1]:
                    self.message(kind="client", type="signal", sender=self.MANAGER[0], destination=":1.30",
                                 path=path, member="QueryEndSession", args=["uint32 0"])
            self.events.append({"event": "query", "flags": 0})
            self.bus.refusals[self.REFUSAL] = {
                "GetAppId": "org.tuna.EndSessionProof", "GetReason": "Proof unsaved document", "GetFlags": 1,
                "GetClientId": self.PROOF}
            self.message(kind="dialog", type="method call", sender=self.MANAGER[0],
                         destination="org.gnome.Shell", member="Open",
                         args=[f"uint32 {self.TYPES[case]}", "uint32 0", "uint32 60"],
                         inhibitors=[self.HELD] + ([] if fault == "refusal-not-in-open" else [self.REFUSAL]))
            self.dialog = {"case": case, "opened": self.clock, "focus": "Cancel"}
            return
        super().ask(case)

    def answer(self, label):
        super().answer(label)
        self.bus.refusals.clear()
        if self.client and self.fault != "no-cancel-signal":
            self.events.append({"event": "cancel"})

    def run(self, action, *arguments, **_):
        if action == "end-session-client-start":
            self.client = True
            return {"client_path": self.PROOF, "existing_clients": list(self.CLIENTS)}
        if action == "end-session-client-observe":
            self.clock += 0.3
            return self.bus.observe(self.PROOF, self.events, arguments)
        if action == "end-session-client-stop":
            self.client = False
            return {"stopped": True}
        if action == "accounts-realname":
            self.names.append(arguments[0])
            self.logout_name = {"proof": "Tuna Proof", "live": "Tuna Live", "restore": "Proof Person"}[arguments[0]]
            if arguments[0] == "live" and self.fault == "name-not-followed":
                self.fault = "wrong-user"
            return {"mode": arguments[0]}
        if action == "end-session-other-user":
            return self.run_other_user(*arguments)
        answer = super().run(action, *arguments)
        if (action == "shell-controls" and self.dialog and self.dialog["case"] != "log-out"
                and self.other is not None and self.fault != "session-not-listed"):
            for name in (self.other, "Private Person"):
                record = self.focus_policy.public_node(f"{name} (console)", "label", True, False, True,
                                                       end_session=True, logout_name=self.logout_name)
                if record is not None:
                    answer["public_controls"].append(record)
        if action == "power-button-observe":
            answer["client_signals"] = [m for m in self.messages if m["kind"] == "client"]
        return answer

    def run_other_user(self, mode, **_):
        self.other_user.append(mode)
        if mode == "stop":
            self.other_dialog_at_stop, self.other = self.dialog, None
            return {"stopped": True}
        if mode == "start":
            self.other = "Tuna Other Proof"
            return {"session": "7"}
        self.clock += 40 if self.fault == "slow-live" else 1
        if self.fault != "name-not-followed":
            self.other = "Tuna Other Live"
        self.avatar = self.fault != "avatar-not-followed"
        return {"mode": "live"}

    def frame(self, label):
        super().frame(label)
        shown = self.dialog and (self.avatar or self.fault == "magenta-before")
        return 100, 100, (b"\xff\x00\xff" * 4096 if shown else b"").ljust(30000, b"\x20")


class EndSessionClientsAndAccounts(unittest.TestCase):
    """#1210: V-QUERY-END-SESSION, V-END-SESSION-ACCOUNTS and
    V-END-SESSION-USERS."""

    def drive(self, case, fault=None, message=None):
        guest, result = FakeProofGuest(fault), {}
        with patch.object(lane, "time", guest):
            if message is None:
                case(guest, guest, guest.identity, result)
            else:
                with self.assertRaisesRegex(RuntimeError, message):
                    case(guest, guest, guest.identity, result)
        self.assertIsNone(guest.dialog, "no countdown left running")
        self.assertFalse(guest.client, "the fixture client is always stopped")
        self.assertEqual(guest.system, [], "logind never asked")
        return guest, result

    def test_every_client_is_asked_and_the_dialog_is_given_the_refusal(self):
        guest, result = self.drive(lane.query_end_session_case)
        self.assertEqual([(row["path"], row["client_id"]) for row in result["during"]["inhibitors"]],
                         [(guest.HELD, None), (guest.REFUSAL, guest.PROOF)])
        self.assertEqual(result["problems"], [])
        self.assertEqual(guest.pressed[-1], ("ret",), "Return on the focused Cancel")

    def test_a_missed_client_or_cancel_fails_the_gate(self):
        self.drive(lane.query_end_session_case, "client-not-asked", "not asked before the dialog.*Client2")
        self.drive(lane.query_end_session_case, "no-cancel-signal", "CancelEndSession")
        self.drive(lane.query_end_session_case, "refusal-not-in-open", "not one inhibitor given to the dialog")
        guest, _ = self.drive(lane.query_end_session_case, "no-restart-row", "power menu's rows")
        self.assertEqual(guest.pressed[-1], ("esc",))

    def test_the_query_verdict_fails_on_every_broken_link(self):
        proof, own = FakeProofGuest.PROOF, FakeProofGuest.CLIENTS[0]
        def signal(path, index, **fields):
            return {"index": index, "type": "signal", "sender": ":1.5", "path": path,
                    "member": "QueryEndSession", **fields}
        def verdict(change=lambda record: None):
            record = {"observed": {"owners": {"session_manager": [":1.5", 1000]},
                                   "client_signals": [signal(own, 11), signal(proof, 12)]},
                      "mark": {"session_count": 10, "system_count": 0},
                      "opened": {"request": {"index": 10}, "open": {"index": 13, "inhibitors": ["/I3", "/I4"]}},
                      "client": {"client_path": proof, "existing_clients": [own]},
                      "during": {"events": [{"event": "query"}],
                                 "inhibitors": [{"path": "/I4", "client_id": proof, **lane.PROOF_CLIENT},
                                                {"path": "/I3", "client_id": None, "app_id": "other",
                                                 "reason": "busy"}]},
                      "after": {"events": [{"event": "query"}, {"event": "cancel"}]}}
            change(record)
            return lane.query_end_session_problems(**record)
        self.assertEqual(verdict(), [])
        def signals(*items):
            return lambda r: r["observed"].update(client_signals=list(items))
        for why, change in (
                ("no client but the fixture", lambda r: r["client"].update(existing_clients=[])),
                ("own client not asked", signals(signal(proof, 12))),
                ("fixture not asked", signals(signal(own, 11))),
                ("asked only after Open", signals(signal(own, 11), signal(proof, 14))),
                ("asked before the request", signals(signal(own, 9), signal(proof, 12))),
                ("asked by another process", signals(signal(own, 11, sender=":1.99"), signal(proof, 12))),
                ("another signal", signals(signal(own, 11, member="Stop"), signal(proof, 12))),
                ("no manager", lambda r: r["observed"]["owners"].update(session_manager=None)),
                ("fixture never heard it", lambda r: r["during"].update(events=[])),
                ("no refusal", lambda r: r["during"]["inhibitors"].pop(0)),
                ("refusal not given to the dialog", lambda r: r["opened"]["open"].update(inhibitors=["/I3"])),
                ("refusal without its reason", lambda r: r["during"]["inhibitors"][0].update(reason="")),
                ("refusal listed twice", lambda r: r["during"]["inhibitors"].append(r["during"]["inhibitors"][0])),
                ("no CancelEndSession", lambda r: r["after"]["events"].pop())):
            with self.subTest(why):
                self.assertTrue(verdict(change))

    def test_log_out_follows_the_account_name_and_restores_it(self):
        guest, result = self.drive(lane.end_session_accounts_case)
        self.assertEqual(guest.names, ["proof", "live", "restore"])
        self.assertEqual(guest.pressed[-1], ("ret",))
        self.assertIn("opened", result)

    def test_a_stale_name_or_disturbed_session_fails_and_still_restores(self):
        for fault, message in (("name-not-followed", "new AccountsService name"),
                               ("wrong-user", "60 s countdown"),
                               ("no-dialog", "did not open"),
                               ("session-replaced", "disturbed the session")):
            with self.subTest(fault=fault):
                guest, _ = self.drive(lane.end_session_accounts_case, fault, message)
                self.assertEqual(guest.names[-1], "restore")

    def drive_users(self, fault=None, message=None):
        guest, result = self.drive(lambda qmp, agent, identity, result: lane.end_session_users_case(
            qmp, agent, identity, qmp.frame, result), fault, message)
        self.assertEqual(guest.other_user[-1], "stop", "the second account is always retired")
        self.assertIsNone(guest.other_dialog_at_stop, "the dialog is gone before the slower clean-up")
        return guest, result

    def test_restart_lists_the_other_users_session_and_follows_its_account(self):
        guest, result = self.drive_users()
        self.assertEqual(guest.other_user, ["start", "live", "stop"])
        self.assertEqual(guest.pressed[-1], ("ret",), "Return on the focused Cancel")
        self.assertNotIn(("esc",), guest.pressed)
        self.assertEqual((result["magenta_before"], result["magenta_after"]), (0, 4096))
        self.assertIn("opened", result)

    def test_an_unlisted_stale_or_disturbed_other_session_fails_and_still_cleans_up(self):
        for fault, message, escaped in (
                ("session-not-listed", "other user's session", True),
                ("magenta-before", "before it is set", True),
                ("name-not-followed", "new real name", True),
                ("avatar-not-followed", "new avatar", True),
                ("slow-live", "too late in the countdown", True),
                ("no-dialog", "did not open", True),
                ("session-replaced", "disturbed the session", False)):
            with self.subTest(fault=fault):
                guest, _ = self.drive_users(fault, message)
                self.assertEqual(("esc",) in guest.pressed, escaped)

    def test_the_observer_names_only_the_fixed_other_user_labels(self):
        policy = FakeProofGuest().focus_policy
        names = lifecycle_functions("OTHER_USER_NAMES")["OTHER_USER_NAMES"]
        labels = {f"{name} (console)" for name in names.values()}
        self.assertEqual(policy.OTHER_USER_LABELS, labels)
        self.assertEqual({lane.OTHER_USER_FIRST, lane.OTHER_USER_LIVE}, labels)
        def node(text, role="label", end_session=True):
            return policy.public_node(text, role, True, False, True, end_session=end_session,
                                      logout_name="Proof Person")
        for label in labels:
            self.assertEqual(node(label)["label"], label)
            self.assertIsNone(node(label, end_session=False), "end-session mode only")
            self.assertIsNone(node(label, role="push button"))
            for text in ("Private Person (console)", "Proof Person (console)", label + " diary.txt",
                         "x" + label, label.replace("console", "remote"), label.removesuffix(" (console)")):
                self.assertIsNone(node(text), text)

    def other_user_guest(self, temp, **faults):
        """The guest agent's own fixture code against a fake account
        database, AccountsService, systemd and logind."""
        import shlex
        root = Path(temp)
        for directory in ("users", "icons", "dev"):
            (root / directory).mkdir(exist_ok=True)
        (root / "dev/vcs12").touch()
        (root / "active").write_text("tty2\n")
        world = SimpleNamespace(account=False, session=False, manager=False, name="", icon="", calls=[],
                                clock=0.0, sticky=2, properties={
                                    "Name": "tuna-zz-other", "Class": "user", "Type": "tty", "State": "online",
                                    "VTNr": "13", **faults})
        def getpwnam(name):
            if not world.account:
                raise KeyError(name)
            return SimpleNamespace(pw_uid=1005, pw_name=name)
        def call(*args, check=True, **_):
            world.calls.append(args)
            if args[0] == "useradd":
                world.account = True
            elif args[0] == "userdel":
                assert not world.session and not world.manager, "userdel refuses a user with processes"
                world.account = False
            elif args[0] == "systemd-run":
                world.session = world.manager = True
            elif args[:2] == ("systemctl", "stop"):
                world.session = False
            elif args[:2] == ("loginctl", "list-sessions"):
                if not world.session and world.manager and "terminate-user" in [c[1] for c in world.calls]:
                    world.sticky -= 1
                    world.manager = world.sticky > 0
                return "\n".join(["2 1000 tuna-test seat0"] + ["7 1005 tuna-zz-other seat0"] * world.session
                                 + ["8 1005 tuna-zz-other -"] * world.manager)
            elif args[:2] == ("loginctl", "show-session"):
                values = world.properties if args[2] == "7" else {**world.properties, "Class": "manager"}
                return "\n".join(f"{key}={value}" for key, value in {**values, "Id": args[2]}.items())
            elif args[0] == "pgrep":
                return "4242" if world.session or world.manager else ""
            elif "FindUserByName" in args:
                return 'o "/org/freedesktop/Accounts/User1005"'
            elif "ListCachedUsers" in args:
                return ('ao 2 "/org/freedesktop/Accounts/User1000" "/org/freedesktop/Accounts/User1005"'
                        if world.account else 'ao 1 "/org/freedesktop/Accounts/User1000"')
            elif "SetRealName" in args:
                world.name = args[-1]
            elif "SetIconFile" in args:
                world.png = Path(args[-1]).read_bytes()
                world.icon = str(root / "icons/tuna-zz-other")
                Path(world.icon).write_bytes(world.png)
            elif "get-property" in args:
                return json.dumps({"data": world.name if args[-1] == "RealName" else world.icon})
            return ""
        def sleep(seconds):
            world.clock += seconds
        world.scope = lifecycle_functions(
            "read_real_name", "set_real_name", "account_path", "account_property", "await_fixture",
            "OTHER_USER", "OTHER_USER_NAMES", "OTHER_USER_UNIT", "solid_png", "other_user_sessions",
            "unused_vt", "end_session_other_user", "other_user_start", "other_user_live", "other_user_stop",
            json=json, shlex=shlex, pathlib=__import__("pathlib"), struct=__import__("struct"),
            zlib=__import__("zlib"), call=call, pwd=SimpleNamespace(getpwnam=getpwnam),
            time=SimpleNamespace(monotonic=lambda: world.clock, sleep=sleep),
            ACCOUNTS_STATE=root, ACTIVE_VT=root / "active", DEVICES=root / "dev",
            OTHER_USER_ICON=root / "proof.png")
        world.root = root
        return world

    def test_the_other_user_fixture_opens_a_real_session_and_removes_every_trace(self):
        import struct
        import zlib
        with tempfile.TemporaryDirectory() as temp:
            world = self.other_user_guest(temp)
            fixture = world.scope["end_session_other_user"]
            started = fixture("start")
            self.assertEqual((started["session"], started["vt"]), ("7", 13), "tty12 is allocated already")
            self.assertEqual(world.name, "Tuna Other Proof")
            unit = next(args for args in world.calls if args[0] == "systemd-run")
            for wanted in ("--property=User=tuna-zz-other", "--property=PAMName=login",
                           "--property=TTYPath=/dev/tty13"):
                self.assertIn(wanted, unit)
            self.assertFalse([args for args in world.calls if args[0] == "chvt" or "activate" in args])
            fixture("live")
            self.assertEqual(world.name, "Tuna Other Live")
            self.assertEqual(world.png[:8], b"\x89PNG\r\n\x1a\n")
            chunks, rest = {}, world.png[8:]
            while rest:
                size, kind = struct.unpack(">I4s", rest[:8])
                body, (crc,) = rest[8:8 + size], struct.unpack(">I", rest[8 + size:12 + size])
                self.assertEqual(crc, zlib.crc32(kind + body))
                chunks[kind], rest = body, rest[12 + size:]
            self.assertEqual(list(chunks), [b"IHDR", b"IDAT", b"IEND"])
            self.assertEqual(chunks[b"IHDR"], struct.pack(">IIBBBBB", 64, 64, 8, 2, 0, 0, 0), "64 px RGB")
            self.assertEqual(zlib.decompress(chunks[b"IDAT"]), (b"\0" + b"\xff\x00\xff" * 64) * 64)
            (world.root / "users/tuna-zz-other").touch()
            for _ in range(2):
                self.assertEqual(fixture("stop"), {"stopped": True})
                self.assertFalse(world.account or world.session or world.manager)
                self.assertEqual([path.name for path in world.root.rglob("*") if path.is_file()],
                                 ["active", "vcs12"])
            with self.assertRaises(ValueError):
                fixture("arbitrary")

    def test_the_other_user_fixture_refuses_a_session_the_dialog_would_not_list(self):
        for wrong in ({"Class": "background"}, {"Type": "unspecified"}, {"State": "closing"},
                      {"Name": "somebody"}):
            with self.subTest(wrong), tempfile.TemporaryDirectory() as temp:
                world = self.other_user_guest(temp, **wrong)
                with self.assertRaisesRegex(RuntimeError, "logind"):
                    world.scope["end_session_other_user"]("start")
                world.scope["end_session_other_user"]("stop")
                self.assertFalse(world.account or world.session)

    def test_the_refusal_is_read_from_opens_inhibitors_not_from_get_inhibitors(self):
        """From dbus-monitor's text to the verdict's row by the guest agent's
        own code: Open's multi-line array names the refusal, GetInhibitors
        never does."""
        guest = FakeProofGuest()
        guest.client = True
        guest.ask("restart")
        listed = guest.bus.call_sync("org.gnome.SessionManager", "/org/gnome/SessionManager",
                                     "org.gnome.SessionManager", "GetInhibitors").unpack()[0]
        self.assertNotIn(guest.REFUSAL, listed)
        request = ("method call time=1.0 sender=:1.20 -> destination=org.gnome.SessionManager serial=12 "
                   "path=/org/gnome/SessionManager; interface=org.gnome.SessionManager; member=Reboot\n")
        lines = ("method call time=1.1 sender=:1.5 -> destination=org.gnome.Shell serial=40 "
                 "path=/org/gnome/SessionManager/EndSessionDialog; "
                 "interface=org.gnome.SessionManager.EndSessionDialog; member=Open\n"
                 "   uint32 2\n   uint32 0\n   uint32 60\n   array [\n"
                 f'      object path "{guest.HELD}"\n      object path "{guest.REFUSAL}"\n   ]\n'
                 ).splitlines(keepends=True)
        mark = {"session_count": 0, "system_count": 0}
        case = lane.END_SESSION_CASES["restart"]
        observation = ShellMenuEndSession.agent_observation
        # dbus-monitor writes line by line: an Open still being written is
        # not one without inhibitors.
        for written in range(len(lines)):
            observed = observation(self, request + "".join(lines[:written]))
            self.assertIsNone(lane.end_session_opened(observed, mark, case, 1000), written)
        opened = lane.end_session_opened(observation(self, request + "".join(lines)), mark, case, 1000)
        self.assertEqual(opened["open"]["inhibitors"], [guest.HELD, guest.REFUSAL])
        during = guest.run("end-session-client-observe", *opened["open"]["inhibitors"])
        self.assertEqual(during["inhibitors"], [
            {"path": guest.HELD, "app_id": "other", "reason": "busy", "flags": 1, "client_id": None},
            {"path": guest.REFUSAL, **lane.PROOF_CLIENT, "flags": 1, "client_id": guest.PROOF}])
        self.assertEqual(guest.run("end-session-client-observe")["inhibitors"], [], "none asked for")
        with self.assertRaisesRegex(ValueError, "not a session inhibitor"):
            guest.run("end-session-client-observe", "/org/gnome/SessionManager")

    def test_dbus_monitor_text_keeps_the_client_signals_path(self):
        scope = lifecycle_functions("dbus_monitor_messages", re=__import__("re"))
        messages = scope["dbus_monitor_messages"](
            "signal time=2.0 sender=:1.5 -> destination=:1.30 serial=11 "
            "path=/org/gnome/SessionManager/Client2; "
            "interface=org.gnome.SessionManager.ClientPrivate; member=QueryEndSession\n   uint32 0\n")
        self.assertEqual([(m["type"], m["sender"], m["path"], m["member"]) for m in messages],
                         [("signal", ":1.5", "/org/gnome/SessionManager/Client2", "QueryEndSession")])

    def test_accounts_fixture_waits_for_the_service_and_restores_the_original(self):
        import shlex
        for sticks in (True, False):
            with self.subTest(sticks=sticks), tempfile.TemporaryDirectory() as temp:
                clock = [0.0]
                service = {"name": "Original", "pending": [], "set": []}
                def call(*args, **_):
                    if "FindUserByName" in args:
                        return 'o "/org/freedesktop/Accounts/User1000"'
                    if "SetRealName" in args:
                        service["set"].append(args[-1])
                        service["pending"] = [service["name"]] * 2 + [args[-1]] if sticks else []
                        return ""
                    if service["pending"]:
                        service["name"] = service["pending"].pop(0)
                    return json.dumps({"type": "s", "data": service["name"]})
                def sleep(seconds):
                    clock[0] += seconds
                scope = lifecycle_functions(
                    "accounts_realname", "set_real_name", "read_real_name", "account_property", "account_path",
                    "ACCOUNTS_REALNAME_MODES",
                    json=json, shlex=shlex, call=call, OWNER=SimpleNamespace(pw_name="tuna-test"),
                    time=SimpleNamespace(monotonic=lambda: clock[0], sleep=sleep),
                    ACCOUNTS_REALNAME_STATE=Path(temp) / "realname.json")
                if not sticks:
                    with self.assertRaisesRegex(RuntimeError, "never reported"):
                        scope["accounts_realname"]("proof")
                    continue
                for mode, name in (("proof", "Tuna Proof"), ("live", "Tuna Live"), ("restore", "Original")):
                    self.assertEqual(scope["accounts_realname"](mode), {"mode": mode})
                    self.assertEqual(service["name"], name, "the service reports the name before the lane goes on")
                self.assertFalse((Path(temp) / "realname.json").exists())
                scope["accounts_realname"]("restore")
                self.assertEqual(service["set"], ["Tuna Proof", "Tuna Live", "Original"])
                with self.assertRaises(ValueError):
                    scope["accounts_realname"]("arbitrary")


# The user's own focus policy, not GNOME's defaults.
FOCUS_ORIGINAL = {"focus-mode": "mouse", "auto-raise": "false", "auto-raise-delay": "300", "raise-on-click": "true",
                  "mouse-button-modifier": "<Super>", "resize-with-right-button": "false"}


class FakePowerGuest(FakeEndSessionGuest):
    """The guest as V-LOCKDOWN leaves it: tuna-test still logged in, in a
    session whose power menu offers Suspend alone. It reboots, shows the
    greeter only when nobody is logged in, and powers off. It is also QEMU.
    `receipt` turns logind's method into the serial records that log it."""
    COMPOSITOR_PID, SHELL_PID = 600, 601

    def __init__(self, serial, fault=None, receipt=None):
        super().__init__(fault, logout_name=None)
        self.serial, self.boot, self.down_until = serial, 1, 0.0
        self.receipt = receipt or self.whole_receipt
        self.logged_in = self.locked_down = True
        self.prompt = self.typed = self.monitored = False
        self.exit_code = None
        self.poisoned = self.unreachable = False
        self.privacy = {"disable-camera": "false", "disable-microphone": "false",
                        "old-files-age": "uint32 30", "remove-old-trash-files": "false"}
        self.zone = "Etc/UTC"
        self.multitasking = {"num-workspaces": "4", "dynamic-workspaces": "true", "workspaces-only-on-primary": "true"}
        self.apps_edges = {"edge-tiling": "", "current-workspace-only": ""}
        self.focus_keys = dict(FOCUS_ORIGINAL)
        self.focus_reads = 0
        self.focus_probe_down = False

    @classmethod
    def whole_receipt(cls, method):
        return [(cls.COMPOSITOR_PID, f"tuna-compositor: session manager: logind {method} sent")]

    def log(self, *records):
        """Session stderr as the serial console shows it."""
        with open(self.serial, "a") as stream:
            for pid, text in records:
                stream.write(f"[{self.clock:12.6f}] gdm-wayland-session[{pid}]: {text}\n")

    def reboot(self):
        self.boot += 1
        self.down_until = self.clock + 20
        self.logged_in = self.locked_down = self.quick = self.menu = self.monitored = False
        self.dialog = None

    def request_reboot(self):
        self.reboot()

    def close(self):
        self.poisoned = True  # as GuestAgent.close() does

    def focusable(self):
        controls = super().focusable()
        return [c for c in controls if not (self.locked_down and c in self.ROW_CASE)]

    def keys(self, *names, **_):
        if not self.logged_in:
            self.clock += 0.2
            if names == ("esc",):
                self.prompt = self.typed = False
            elif names == ("ret",) and self.typed:
                self.logged_in = True
                # Sheared as in run 38102898073: the bare prefix comes first.
                self.log((self.SHELL_PID, "tuna-shell-gtk: keybindings:"), (self.SHELL_PID, "82"),
                         (self.SHELL_PID, " grabs, maximize on"))
            elif names == ("ret",):
                self.prompt = True
            return
        if names == ("tab",) and self.dialog:
            self.clock += 0.2
            title = self.TITLES[self.dialog["case"]]
            self.dialog["focus"] = title if self.dialog["focus"] == "Cancel" else "Cancel"
            return
        super().keys(*names)

    def type_text(self, _text):
        self.typed = self.prompt

    def answer(self, label):
        if label == "Cancel":
            super().answer(label)
            return
        assert not self.monitored, "the bus monitors are stopped before the guest goes down"
        self.dialog = None
        if self.fault == "logind-refused":
            return
        method = "Reboot" if label == "Restart" else "PowerOff"
        self.log(*self.receipt(method))
        if self.fault == "stays-up":
            return
        if label == "Restart":
            self.reboot()
        else:
            self.exit_code = 1 if self.fault == "qemu-error" else 0

    def cmd(self, name, **args):
        if name != "screendump":
            return super().cmd(name, **args)
        pixel = lambda i: bytes([(i * 31) % 256, (i * 67) % 256, (i * 113) % 256])
        row = b"".join(pixel(0 if self.fault == "black-greeter" else i) for i in range(lane.WIDTH))
        Path(args["filename"]).write_bytes(f"P6\n{lane.WIDTH} {lane.HEIGHT}\n255\n".encode() + row * lane.HEIGHT)
        return {}

    def wait(self, timeout):
        if self.exit_code is None:
            raise lane.subprocess.TimeoutExpired("qemu", timeout)
        return self.exit_code

    def run(self, action, *arguments, **_):
        assert not self.poisoned, "a closed or poisoned guest agent connection was used again"
        if self.clock < self.down_until or self.exit_code is not None:
            self.clock += 0.3
            self.poisoned = True
            raise TimeoutError("the guest is down")
        if action == "greeter":
            self.clock += 0.3
            return {"probe_uid": 0, "manager_active": True, "manager": "gdm", "boot_id": f"boot-{self.boot}",
                    "compositor_pids": ["1000"] if self.logged_in else [],
                    "greeter_uids": [] if self.logged_in else [120],
                    "greeter_pids": [] if self.logged_in else ["200"],
                    "greeter_sessions": [{"Active": "no" if self.logged_in else "yes", "User": "120",
                                          "Service": "gdm-launch-environment"}],
                    "greeter_shells": [], "greeter_kind": "tuna-greeter",
                    "greeter_compositors": [{"uid": 120, "pid": 199, "argv": ["tuna-compositor", "--greeter"],
                                             "unit": "tuna-greeter.service"}],
                    "greeter_clients": [{"uid": 120, "pid": 200, "ppid": 199}]}
        if action == "inventory":
            return {"processes": [{"executable": "tuna-compositor", "pid": 1000}]}
        if action in ("power-button-start", "power-button-stop"):
            self.monitored = action == "power-button-start"
            return {}
        if action.startswith("privacy-persist-"):
            assert self.logged_in, "the privacy keys belong to a session"
            if self.fault == "privacy-probe-hangs":
                self.poisoned = True
                raise TimeoutError("privacy probe")
            if action == "privacy-persist-set":
                self.privacy.update(value.split("=", 1) for value in arguments)
                return {}
            return {"boot_id": f"boot-{self.boot}", "settings": dict(self.privacy), "backend": "tuna-shell-gtk",
                    "lockdown": {key: self.privacy[key] == "true" for key in ("disable-camera", "disable-microphone")}}
        if action.startswith("datetime-persist-"):
            assert self.logged_in, "the panel clock belongs to a session"
            if self.fault == "datetime-probe-hangs":
                self.poisoned = True
                raise TimeoutError("datetime probe")
            if action == "datetime-persist-set":
                self.zone, = arguments
                return {}
            epoch = 1791704435  # 2026-10-11 07:40:35 UTC, 20:40 in Auckland
            return {"boot_id": f"boot-{self.boot}", "timezone": self.zone, "local_rtc": "no",
                    "localtime_link": f"../usr/share/zoneinfo/{self.zone}", "epoch": epoch, "panel_error": None,
                    "labels": ["Oct 11  20:40" if self.zone == "Pacific/Auckland" else "Oct 11  07:40"]}
        if action == "wm-apps-edges":
            assert self.logged_in, "the Multitasking keys belong to a session"
            if arguments[0] == "set":
                self.apps_edges[arguments[1]] = arguments[2]
                return {}
            return dict(self.apps_edges)
        if action == "wm-multitasking":
            assert self.logged_in, "the Multitasking keys belong to a session"
            if self.fault == "multitasking-probe-hangs":
                self.poisoned = True
                raise TimeoutError("multitasking probe")
            if arguments[0] == "set":
                self.multitasking[arguments[1]] = arguments[2]
                return {}
            dynamic = self.multitasking["dynamic-workspaces"] == "true"
            count = int(self.multitasking["num-workspaces"])
            return {"boot_id": f"boot-{self.boot}", "scene": {
                "workspaces": list(range(2 if dynamic else count)), "active_workspace": 0,
                "multitasking": {"dynamic_workspaces": dynamic, "num_workspaces": count,
                                 "workspaces_only_on_primary": self.multitasking["workspaces-only-on-primary"] == "true",
                                 "edge_tiling": self.apps_edges["edge-tiling"] != "false"}}}
        if action.startswith("wm-focus-"):
            return self.focus_probe(action, *arguments)
        return super().run(action, *arguments)

    def focus_probe(self, action, *arguments):
        """tuna-vm-wm-gates' focus actions: a failure is a gates_error."""
        assert self.logged_in, "the focus policy belongs to a session"
        restarted = self.boot == 3
        stored = self.focus_keys["focus-mode"] == "sloppy"
        hangs = {"focus-probe-hangs": True, "focus-hangs-once-set": stored and not restarted,
                 "focus-hangs-after-restart": stored and restarted}.get(self.fault, False)
        if hangs and not (self.focus_probe_down and self.fault != "focus-probe-hangs"):
            self.poisoned = self.focus_probe_down = True
            raise TimeoutError("focus probe")
        if action == "wm-focus-policy":
            verb, name, value = arguments
            assert verb == "set" and name in FOCUS_ORIGINAL, arguments
            if self.fault == "focus-set-refused" and (name, value) == ("raise-on-click", "false"):
                return {"gates_error": "CalledProcessError: gsettings set returned 1"}
            if self.fault == "focus-restore-refused" and restarted and name == "auto-raise-delay":
                return {"gates_error": "CalledProcessError: gsettings set returned 1"}
            self.focus_keys[name] = value
            return {name: value}
        assert action == "wm-focus-observe" and not arguments, (action, arguments)
        self.clock += 0.3
        if restarted:
            self.focus_reads += 1
            if self.fault == "focus-value-lost" and self.focus_reads == 1:
                self.focus_keys["auto-raise-delay"] = "500"
            if self.fault == "focus-late" and self.focus_reads == 1:
                return {"gates_error": "FileNotFoundError: tuna-vm-state.json"}
        applied = self.focus_keys
        if (self.fault == "focus-not-applied" and restarted) or self.fault == "focus-never-applied" or (
                self.fault == "focus-late" and restarted and self.focus_reads < 4):
            applied = FOCUS_ORIGINAL
        return {"boot_id": "boot-2" if self.fault == "focus-same-boot" else f"boot-{self.boot}",
                "settings": dict(self.focus_keys), "focus_policy": {
                    "focus_mode": applied["focus-mode"], "auto_raise": applied["auto-raise"] == "true",
                    "auto_raise_delay_ms": int(applied["auto-raise-delay"]),
                    "raise_on_click": applied["raise-on-click"] == "true",
                    "modifier": {"<Super>": 64, "<Alt>": 8}[applied["mouse-button-modifier"]],
                    "resize_with_right_button": applied["resize-with-right-button"] == "true",
                    "focus_change_on_pointer_rest": True}}


class BackgroundPersistStub:
    """Where the lane calls V-BACKGROUND-PERSIST (its own behaviour is
    scripts/tests/test_vm_background_persist.py's): each step's boot and time
    zone."""

    def __init__(self, qmp, evidence, record, read_ppm):
        self.guest, self.record, self.calls, self.recorded = qmp, record, [], False
        qmp.background = self

    def before(self, agent):
        self.calls.append(("before", agent.boot, agent.zone))

    def after(self, agent):
        self.calls.append(("after", agent.boot, agent.zone))

    def recover(self, agent):
        if not agent.poisoned:  # as BackgroundPersist.recover returns early
            self.calls.append(("recover", agent.boot, agent.zone))

    def finish(self):
        if not self.recorded:
            self.recorded = True
            self.record(vm_background_persist.GATE, True, "stub")


class SettingsPowerGuest(FakePowerGuest):
    """FakePowerGuest with the Settings window and keyboard state the real
    #346 gates drive. An open Settings window takes the keys, so the power
    menu gets none until it is closed."""

    def __init__(self, serial, fault=None, receipt=None):
        super().__init__(serial, fault, receipt)
        self.settings_app = FakeSettings()
        self.at_power_menu = []  # (open Settings page, Num Lock) each time

    def reboot(self):
        super().reboot()
        self.settings_app.reboot()

    def keys(self, *names, **_):
        app = self.settings_app
        if self.logged_in and (app.page or names in (vm_custom_shortcuts.CHORD, ("num_lock",))):
            self.clock += 0.2
            app.keys(*names)
        else:
            super().keys(*names)

    def type_text(self, text):
        if self.settings_app.page:
            self.settings_app.type_text(text)
        else:
            super().type_text(text)

    def run(self, action, *arguments, **options):
        app = self.settings_app
        if action == "power-button-start":
            self.at_power_menu.append((app.page, app.num_lock))
        if not action.startswith(("wm-shortcut-", "wm-numlock-")):
            return super().run(action, *arguments, **options)
        assert self.logged_in, "Settings and Num Lock belong to a session"
        assert not self.poisoned, "a poisoned guest agent connection was used again"
        app.poisoned = False
        try:
            return app.run(action, *arguments)
        except TimeoutError:
            self.poisoned = True
            raise


class ConfirmedPowerGates(unittest.TestCase):
    """#1210: V-RESTART and V-POWER-OFF, from the state V-LOCKDOWN leaves."""

    def drive(self, fault=None, receipt=None, published=False, hang=None):
        def stand_in(gate):
            """test_vm_custom_shortcuts.py drives the real gates; here only
            where in V-RESTART's two sessions the lane calls them."""
            class StandIn:
                def __init__(self, evidence, record, *_):
                    self.record, self.steps = record, []

                def before(self, agent):
                    self.steps.append(("before", guest.boot, dict(guest.focus_keys)))
                    guest.sequence.append((gate, "before"))

                def after(self, agent):
                    self.steps.append(("after", guest.boot, dict(guest.focus_keys)))
                    guest.sequence.append((gate, "after"))

                def recover(self, agent):
                    if not guest.poisoned:
                        self.steps.append(("recover", guest.boot, dict(guest.focus_keys)))

                def finish(self):
                    self.record(gate, True, "stand-in")
                    guest.shortcut_steps[gate] = self.steps
            return StandIn

        def connect(_path):
            if guest.unreachable:
                raise ConnectionRefusedError("no guest agent")
            guest.poisoned = False
            return guest
        with tempfile.TemporaryDirectory() as out:
            os.mkdir(os.path.join(out, "lifecycle"))
            serial = os.path.join(out, "serial.log")
            Path(serial).write_text("")
            # gdm_login saves this; an older published image ships no Tuna greeter.
            Path(out, "shipped-payload.json").write_text('{"payload_sha256": []}')
            if hang:
                guest = SettingsPowerGuest(serial, fault, receipt)
                guest.settings_app.hang = hang
            else:
                guest = FakePowerGuest(serial, fault, receipt)
            recorded = {}
            settings_gates = {} if hang else {"CustomShortcuts": stand_in("V-CUSTOM-SHORTCUTS"),
                                              "NumlockPersist": stand_in("V-NUMLOCK-PERSIST")}
            guest.frame = lambda path: None
            guest.shortcut_steps, guest.sequence = {}, []

            def stub_step(step):
                real = getattr(BackgroundPersistStub, step)

                def run(stub, agent):
                    guest.sequence.append(("V-BACKGROUND-PERSIST", step))
                    real(stub, agent)
                return run
            logged_in, boots = [], {}
            log_in_again = lane.log_in_again

            def log_in(*arguments):
                log_in_again(*arguments)
                logged_in.append(arguments[-1])

            def record(gate, ok, detail):
                self.assertNotIn(gate, recorded, "one verdict per gate")
                recorded[gate], boots[gate] = (ok, detail), guest.boot
            with patch.object(lane, "time", guest), patch.object(vm_focus_persist, "time", guest), \
                    patch.object(lane.guest_agent, "GuestAgent", connect), \
                    patch.object(vm_background_persist, "BackgroundPersist", BackgroundPersistStub), \
                    patch.object(vm_custom_shortcuts, "time", guest), \
                    patch.object(vm_notify_persist, "NotifyPersist", stand_in("V-NOTIFY-PERSIST")), \
                    patch.object(vm_orca_persist, "OrcaPersist", stand_in("V-ORCA-PERSIST")), \
                    patch.object(BackgroundPersistStub, "before", stub_step("before")), \
                    patch.object(BackgroundPersistStub, "after", stub_step("after")), \
                    patch.dict(vm_custom_shortcuts.__dict__, settings_gates), \
                    patch.object(lane, "await_login", lambda agent, _deadline: (agent.logged_in, None)), \
                    patch.object(lane, "log_in_again", log_in):
                lane.run_confirmed_power_gates(guest, "unused.sock", out, serial, guest, record, published=published)
            evidence = json.loads(Path(out, "lifecycle", "confirmed-power.json").read_text())
            focus = json.loads(Path(out, "lifecycle", "focus-persist.json").read_text())
        guest.focus_report = focus
        # Judged in every drive that reaches the first new session, there; the
        # lane's own setdefault fails it in the others.
        profile = recorded.pop("V-SOUND-PROFILE-RESTART", None)
        self.assertEqual(profile is not None, "restart" in logged_in, logged_in)
        if profile is not None:
            self.assertEqual(boots["V-SOUND-PROFILE-RESTART"], 2)
        self.assertEqual(set(recorded), {*lane.CONFIRMED_POWER_GATES, "V-PRIVACY-PERSIST", "V-DATETIME-PERSIST",
                                         "V-WORKSPACES-PERSIST", "V-FOCUS-PERSIST", "V-BACKGROUND-PERSIST",
                                         "V-CUSTOM-SHORTCUTS", "V-NUMLOCK-PERSIST", "V-NOTIFY-PERSIST",
                                         "V-ORCA-PERSIST"})
        return guest, recorded, evidence

    def test_a_sound_profile_probe_that_hangs_costs_the_later_gates_nothing(self):
        """The restart half shares their session: they get a new connection."""
        def hang(qmp, agent, out, record):
            agent.poisoned = True
            record("V-SOUND-PROFILE-RESTART", False, "TimeoutError: the probe hung")
        with patch.object(vm_shell_gates, "run_sound_profile_restart", hang):
            _, recorded, _ = self.drive()
        self.assertTrue(all(ok for ok, _ in recorded.values()), recorded)
        self.assertLessEqual({"V-RESTART", "V-POWER-OFF", "V-PRIVACY-PERSIST", "V-FOCUS-PERSIST"}, set(recorded))

    def test_both_gates_pass_from_the_session_lockdown_left_logged_in(self):
        _, recorded, evidence = self.drive()
        self.assertTrue(recorded["V-RESTART"][0], recorded)
        self.assertTrue(recorded["V-POWER-OFF"][0], recorded)
        self.assertEqual(evidence, {"lane_boot": "boot-1", "before_restart": "boot-2",
                                    "after_restart": "boot-3", "qemu_exit": 0})

    def test_the_background_is_checked_over_the_restart_in_the_time_zone_it_was_set_in(self):
        """#360: set after V-DATETIME-PERSIST's time zone and read back before
        that is restored, since the slideshow starts at a local time."""
        guest, _, _ = self.drive()
        (first, boot, zone), (second, later_boot, later_zone) = guest.background.calls
        self.assertEqual((first, boot, second, later_boot), ("before", 2, "after", 3))
        self.assertEqual(zone, later_zone)
        self.assertNotEqual(zone, "Etc/UTC")

    def test_a_restart_that_never_happens_still_puts_the_background_back(self):
        """#360: no next session runs `after`, so the one left restores, on a
        new connection since the reboot's was closed."""
        for fault in ("logind-refused", "stays-up"):
            with self.subTest(fault):
                guest, _, _ = self.drive(fault)
                self.assertEqual([(step, boot) for step, boot, _ in guest.background.calls],
                                 [("before", 2), ("recover", 2)])
                self.assertEqual([(step, boot) for step, boot, _ in guest.shortcut_steps["V-NOTIFY-PERSIST"]],
                                 [("before", 2), ("recover", 2)])

    def test_a_background_restore_that_loses_its_connection_costs_the_notify_one_nothing(self):
        def hang(stub, agent):
            agent.poisoned = True
        with patch.object(BackgroundPersistStub, "recover", hang):
            guest, _, _ = self.drive("stays-up")
        self.assertEqual([step for step, _, _ in guest.shortcut_steps["V-NOTIFY-PERSIST"]], ["before", "recover"])

    def test_an_unreachable_guest_after_a_restart_that_never_happens_still_records_every_gate(self):
        await_new_greeter = lane.await_new_greeter

        def lose_the_guest(qmp, *arguments, **options):
            if not qmp.background.calls:
                return await_new_greeter(qmp, *arguments, **options)
            qmp.unreachable = True
            raise RuntimeError("no new boot")
        with patch.object(lane, "await_new_greeter", lose_the_guest):
            guest, recorded, _ = self.drive()
        self.assertEqual([step for step, _, _ in guest.background.calls], ["before"])
        self.assertFalse(recorded["V-RESTART"][0])

    def test_a_failed_login_after_the_restart_still_tries_to_put_the_background_back(self):
        """Best effort: the real probe needs a session shell for gsettings."""
        log_in_again = lane.log_in_again

        def refuse_the_next(*arguments):
            if arguments[-1] == "power-off":
                raise RuntimeError("the login after Restart… failed")
            return log_in_again(*arguments)
        with patch.object(lane, "log_in_again", refuse_the_next):
            guest, _, _ = self.drive()
        self.assertEqual([(step, boot) for step, boot, _ in guest.background.calls],
                         [("before", 2), ("recover", 3)])

    def test_privacy_keys_are_read_back_after_the_restart_and_restored(self):
        """#356: on the source-built and the published image."""
        for published in (False, True):
            with self.subTest(published=published):
                guest, recorded, _ = self.drive(published=published)
                self.assertTrue(recorded["V-PRIVACY-PERSIST"][0], recorded)
                self.assertIn("boot-2 -> boot-3", recorded["V-PRIVACY-PERSIST"][1])
                self.assertEqual(guest.privacy, FakePowerGuest(None).privacy)
                self.assertTrue(recorded["V-POWER-OFF"][0], recorded)

    def test_a_time_zone_is_read_back_after_the_restart_and_restored(self):
        """#359: on the source-built and the published image."""
        for published in (False, True):
            with self.subTest(published=published):
                guest, recorded, _ = self.drive(published=published)
                self.assertTrue(recorded["V-DATETIME-PERSIST"][0], recorded)
                self.assertIn("boot-2 -> boot-3", recorded["V-DATETIME-PERSIST"][1])
                self.assertEqual(guest.zone, "Etc/UTC")

    def test_multitasking_settings_are_read_back_after_the_restart_and_restored(self):
        """#337: on the source-built and the published image."""
        for published in (False, True):
            with self.subTest(published=published):
                guest, recorded, _ = self.drive(published=published)
                self.assertTrue(recorded["V-WORKSPACES-PERSIST"][0], recorded)
                self.assertIn("boot-2 -> boot-3", recorded["V-WORKSPACES-PERSIST"][1])
                self.assertEqual(guest.multitasking, FakePowerGuest(None).multitasking)
                self.assertEqual(guest.apps_edges, FakePowerGuest(None).apps_edges)
                self.assertIn("edge-tiling false", recorded["V-WORKSPACES-PERSIST"][1])
    def test_the_focus_policy_is_read_back_after_the_restart_and_restored(self):
        """#347: on the source-built and the published image, also when the
        new session publishes its state, then the policy, a little late."""
        for published, fault in ((False, None), (True, None), (False, "focus-late")):
            with self.subTest(published=published, fault=fault):
                guest, recorded, _ = self.drive(fault, published=published)
                self.assertTrue(all(ok for ok, _ in recorded.values()), recorded)
                self.assertIn("boot-2 -> boot-3", recorded["V-FOCUS-PERSIST"][1])
                self.assertEqual(guest.focus_report["restarted"]["settings"], vm_focus_persist.VALUES)
                self.assertEqual(guest.focus_keys, FOCUS_ORIGINAL)

    def test_settings_gates_run_in_both_sessions_with_the_users_own_focus_policy(self):
        """#346: Settings takes keys before the focus gate sets its policy,
        and after it put the user's back."""
        guest, _, _ = self.drive()
        for gate in ("V-CUSTOM-SHORTCUTS", "V-NUMLOCK-PERSIST"):
            self.assertEqual(guest.shortcut_steps[gate],
                             [("before", 2, FOCUS_ORIGINAL), ("after", 3, FOCUS_ORIGINAL)])

    def test_a_probe_that_hangs_leaves_no_settings_window_or_num_lock_behind(self):
        """#346: the lane's new connection closes Settings, removes the
        shortcut and puts Num Lock back before the power menu is used."""
        def once(action, page, boot):
            fired = []

            def hang(app, probed):
                if fired or (probed, app.page, app.boot) != (action, page, boot):
                    return False
                fired.append(probed)
                return True
            return hang

        def recovery_hangs_too(app, probed):
            """Every tree probe after the reboot, the recovery's included."""
            return probed == "wm-shortcut-tree" and app.boot == 3

        def toggled(app, probed, fired=[]):
            if fired or probed != "wm-shortcut-observe" or not app.num_lock:
                return False
            fired.append(probed)
            return True

        shortcuts, numlock = "V-CUSTOM-SHORTCUTS", "V-NUMLOCK-PERSIST"
        for name, hang, failed, removed in (
                ("focus wait", once("wm-shortcut-observe", "panel", 2), shortcuts, True),
                ("Add dialog", once("wm-shortcut-tree", "add", 2), shortcuts, True),
                ("chord capture", once("wm-shortcut-tree", "capture", 2), shortcuts, True),
                ("closing after Add", once("wm-shortcut-settings", "custom", 2), shortcuts, True),
                ("Remove", once("wm-shortcut-tree", "edit", 3), shortcuts, True),
                ("Remove and its recovery", recovery_hangs_too, shortcuts, False),
                ("Num Lock on", toggled, numlock, True)):
            with self.subTest(name):
                guest, recorded, _ = self.drive(hang=hang)
                self.assertIn("TimeoutError", recorded[failed][1])
                self.assertEqual([gate for gate, (ok, _) in recorded.items() if not ok], [failed], recorded)
                self.assertEqual([page for page, _ in guest.at_power_menu], [None, None])
                self.assertIsNone(guest.settings_app.page)
                if failed == numlock:
                    self.assertFalse(guest.at_power_menu[0][1], "Num Lock is back before the restart")
                if removed:
                    self.assertEqual(vm_custom_shortcuts.mine({"shortcuts": guest.settings_app.shortcuts}), [])
                    self.assertFalse(guest.settings_app.installed)

    def test_notification_keys_span_the_restart_with_the_users_own_focus_policy(self):
        """#348: notifications are sent in the next session once the focus
        gate put the user's policy back; with no next session, the fixtures
        are removed in the one left."""
        guest, _, _ = self.drive()
        self.assertEqual(guest.shortcut_steps["V-NOTIFY-PERSIST"],
                         [("before", 2, FOCUS_ORIGINAL), ("after", 3, FOCUS_ORIGINAL)])
        guest, _, _ = self.drive("logind-refused")
        self.assertEqual([step[:2] for step in guest.shortcut_steps["V-NOTIFY-PERSIST"]],
                         [("before", 2), ("recover", 2)])

    def test_the_screen_reader_is_on_only_while_no_other_restart_gate_runs(self):
        """#352: a running Orca would disturb them, so it is switched on after
        every other `before` and checked and switched off before every other
        `after`."""
        guest, _, _ = self.drive()
        sequence = guest.sequence
        orca_on = sequence.index(("V-ORCA-PERSIST", "before"))
        orca_off = sequence.index(("V-ORCA-PERSIST", "after"))
        self.assertIn(("V-BACKGROUND-PERSIST", "before"), sequence[:orca_on])
        self.assertEqual({step for _, step in sequence[:orca_on]}, {"before"})
        self.assertEqual(orca_off, orca_on + 1, sequence)
        self.assertIn(("V-BACKGROUND-PERSIST", "after"), sequence[orca_off + 1:])
        guest, _, _ = self.drive("logind-refused")
        self.assertEqual([step for step, _, _ in guest.shortcut_steps["V-ORCA-PERSIST"]], ["before", "recover"])

    def test_each_focus_persistence_fault_fails_that_gate_alone(self):
        """The user's values come back, whatever failed and whichever
        connection was lost."""
        for fault, message in (("focus-value-lost", "lost over the restart: {'auto-raise-delay': '500'}"),
                               ("focus-not-applied", "the new compositor does not report"),
                               ("focus-never-applied", "never reached the compositor"),
                               ("focus-same-boot", "boot ID did not change"),
                               ("focus-set-refused", "gsettings set returned 1"),
                               ("focus-hangs-once-set", "TimeoutError"),
                               ("focus-hangs-after-restart", "TimeoutError"),
                               ("focus-probe-hangs", "TimeoutError")):
            with self.subTest(fault=fault):
                guest, recorded, _ = self.drive(fault)
                self.assertIn(message, recorded["V-FOCUS-PERSIST"][1])
                self.assertEqual([gate for gate, (ok, _) in recorded.items() if not ok], ["V-FOCUS-PERSIST"], recorded)
                self.assertEqual(guest.focus_keys, FOCUS_ORIGINAL)

    def test_one_focus_value_that_cannot_be_restored_keeps_no_other(self):
        guest, recorded, _ = self.drive("focus-restore-refused")
        self.assertEqual([gate for gate, (ok, _) in recorded.items() if not ok], ["V-FOCUS-PERSIST"], recorded)
        self.assertIn("not restored", recorded["V-FOCUS-PERSIST"][1])
        self.assertEqual({k for k, v in guest.focus_keys.items() if v != FOCUS_ORIGINAL[k]}, {"auto-raise-delay"})

    def test_a_focus_value_already_stored_proves_nothing(self):
        with patch.dict(FOCUS_ORIGINAL, {"auto-raise": "true"}):
            _, recorded, _ = self.drive()
        self.assertFalse(recorded["V-FOCUS-PERSIST"][0])
        self.assertIn("already set before the gate set them: ['auto-raise']", recorded["V-FOCUS-PERSIST"][1])

    def test_a_hanging_persistence_probe_costs_no_other_gate_its_verdict(self):
        """Its poisoned connection is replaced before the next probe."""
        for fault, failed in (("privacy-probe-hangs", "V-PRIVACY-PERSIST"),
                              ("datetime-probe-hangs", "V-DATETIME-PERSIST"),
                              ("multitasking-probe-hangs", "V-WORKSPACES-PERSIST")):
            with self.subTest(fault=fault):
                _, recorded, _ = self.drive(fault)
                self.assertIn("TimeoutError", recorded[failed][1])
                self.assertEqual([gate for gate, (ok, _) in recorded.items() if not ok], [failed], recorded)

    def test_a_logind_receipt_split_across_serial_records_still_counts(self):
        """One eprintln! can reach the serial console in pieces, with the
        shell's between them; journald drops a piece's trailing space."""
        compositor, shell = FakePowerGuest.COMPOSITOR_PID, FakePowerGuest.SHELL_PID
        for prefix in ("tuna-compositor: session manager: logind", "tuna-compositor: session manager: logind "):
            with self.subTest(prefix=prefix):
                _, recorded, _ = self.drive(receipt=lambda method: [
                    (compositor, prefix), (shell, "tuna-shell-gtk: end session: confirmed"),
                    (compositor, method), (shell, "tuna-shell-gtk: quick settings: closed"),
                    (compositor, " sent")])
                self.assertTrue(recorded["V-RESTART"][0], recorded)
                self.assertTrue(recorded["V-POWER-OFF"][0], recorded)

    def test_only_the_session_managers_receipt_for_the_method_counts(self):
        compositor, shell = FakePowerGuest.COMPOSITOR_PID, FakePowerGuest.SHELL_PID
        receipt = "tuna-compositor: session manager: logind Reboot sent"
        for why, records in (
                ("another method", [(compositor, receipt.replace("Reboot", "PowerOff"))]),
                ("unfinished", [(compositor, "tuna-compositor: session manager: logind"), (compositor, "Reboot")]),
                ("pieces of two processes", [(compositor, "tuna-compositor: session manager: logind"),
                                             (shell, "Reboot sent")]),
                ("quoted by another record", [(shell, f"tuna-shell-gtk: saw {receipt}")])):
            with self.subTest(why):
                _, recorded, _ = self.drive("stays-up", receipt=lambda _method, records=records: records)
                self.assertFalse(recorded["V-RESTART"][0])
                self.assertIn("never reached logind's Reboot", recorded["V-RESTART"][1])

    def test_a_restart_that_logind_refuses_or_ignores_fails_both(self):
        for fault, message in (("logind-refused", "never reached logind's Reboot"),
                               ("stays-up", "still the old boot"),
                               ("black-greeter", "not painted a settled frame"),
                               ("no-restart-row", "power menu's rows"),
                               ("manager-not-compositor", "did not open")):
            with self.subTest(fault=fault):
                guest, recorded, _ = self.drive(fault)
                self.assertFalse(recorded["V-RESTART"][0])
                self.assertIn(message, recorded["V-RESTART"][1])
                self.assertEqual(recorded["V-POWER-OFF"], (False, "not run: V-RESTART failed"))
                self.assertIsNone(guest.dialog, "no countdown left running")

    def test_a_power_off_that_does_not_end_qemu_cleanly_fails(self):
        _, recorded, _ = self.drive("qemu-error")
        self.assertTrue(recorded["V-RESTART"][0])
        self.assertFalse(recorded["V-POWER-OFF"][0])
        with patch.object(FakePowerGuest, "wait", side_effect=lane.subprocess.TimeoutExpired("qemu", 90)):
            _, recorded, _ = self.drive()
        self.assertTrue(recorded["V-RESTART"][0])
        self.assertFalse(recorded["V-POWER-OFF"][0])
        self.assertIn("TimeoutExpired", recorded["V-POWER-OFF"][1])


if __name__ == "__main__":
    unittest.main()
