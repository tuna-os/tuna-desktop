#!/usr/bin/env python3
"""Protect the guest lifecycle helper: inventory, sign-in, authentication and lock.

vm-boot-tests.py runs these too; CI runs that file.
"""
import importlib.machinery
import importlib.util
import io
import ast
import base64
import json
import os
import re
import shlex
import shutil
import subprocess
import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch
from types import SimpleNamespace

loader = importlib.machinery.SourceFileLoader("vm_boot_lane", str(Path(__file__).resolve().parents[1] / "tuna-vm-lane"))
spec = importlib.util.spec_from_loader(loader.name, loader)
lane = importlib.util.module_from_spec(spec)
loader.exec_module(lane)


def guest_identity(prefix="tuna"):
    """The lifecycle helper's shipped-identity globals for a guest prefix."""
    compositor = f"{prefix}-compositor"
    return {"PREFIX": prefix, "COMPOSITOR": compositor, "COMPOSITOR_COMM": compositor[:15],
            "SHELL_GTK": f"{prefix}-shell-gtk", "NESTED": f"{prefix}-nested-",
            "LOCK_PAM": f"/etc/pam.d/{prefix}-lock"}


def with_owner_login_session(scope):
    """Add the lifecycle's login-session lookup to an inventory test scope."""
    source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
    fn = next(n for n in ast.parse(source.read_text()).body
              if isinstance(n, ast.FunctionDef) and n.name == "owner_login_session")
    exec(compile(ast.Module(body=[fn], type_ignores=[]), str(source), "exec"), scope)
    return scope


class DeviceInventoryProjection(unittest.TestCase):
    def inventory(self, state, session="Id=3\nVTNr=2\nUser=1000\nService=gdm-password\nType=wayland\nClass=user"):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        fn = next(n for n in ast.parse(source.read_text()).body
                  if isinstance(n, ast.FunctionDef) and n.name == "inventory")
        def call(*args, check=True):
            if args[1] == "list-sessions":
                return "1 1000 tuna-test seat0 tty1"
            return session
        scope = {"json": json, "STATE": SimpleNamespace(read_text=lambda: json.dumps(state)),
                 "pathlib": SimpleNamespace(Path=lambda _: SimpleNamespace(iterdir=lambda: [])),
                 "OWNER": SimpleNamespace(pw_uid=1000), "LOGIN_SERVICE": "gdm-password",
                 "os": SimpleNamespace(geteuid=lambda: 0), "call": call,
                 "classify_pam_helpers": lambda _: (None, []), "pam_process_snapshot": lambda: []}
        exec(compile(ast.Module(body=[fn], type_ignores=[]), str(source), "exec"), with_owner_login_session(scope))
        return scope["inventory"]()

    def test_gdm_password_session_on_its_new_vt_is_the_owner(self):
        gdm = "Id=3\nVTNr=2\nUser=1000\nService=gdm-password\nType=wayland\nClass=user"
        self.assertEqual(self.inventory(self.state(), gdm)["session"]["Service"], "gdm-password")

    def test_login_service_and_vt_must_match_the_fixture(self):
        for session in ("Id=1\nVTNr=1\nUser=1000\nService=greetd\nClass=user",
                        "Id=3\nVTNr=\nUser=1000\nService=gdm-password\nClass=user",
                        "Id=3\nVTNr=2\nUser=1001\nService=gdm-password\nClass=user",
                        "Id=3\nVTNr=2\nUser=1000\nService=gdm-password\nClass=manager"):
            with self.subTest(session=session), self.assertRaises(RuntimeError):
                self.inventory(self.state(), session)

    def state(self):
        return dict.fromkeys(("locked", "windows", "focused", "active_workspace",
                              "overview_open", "pointer_position", "native_relative_motion_count"))

    def test_live_device_state_survives_guest_projection(self):
        state = self.state()
        state["input_devices"] = [{"kind": "pointer", "accel_available": True,
                                   "accel_speed": 0.5, "natural_available": True,
                                   "natural_scroll": False}]
        self.assertEqual(self.inventory(state)["state"]["input_devices"], state["input_devices"])

    def test_missing_device_snapshot_stays_absent_never_an_empty_list(self):
        # Published pre-key guests still project (ShippedSnapshotInventory);
        # their missing list must not read as "no devices", which consumers
        # would accept as a real empty inventory.
        projected = self.inventory(self.state())["state"]
        self.assertIn("input_devices", projected)
        self.assertIsNone(projected["input_devices"])

    def test_power_save_mode_and_rendered_frames_reach_v_unlock_wake(self):
        # V-UNLOCK-WAKE reads the blank and the frames after the wake from
        # the inventory alone.
        state = self.state() | {"power_save_mode": 3, "rendered_frames": 1234}
        projected = self.inventory(state)["state"]
        self.assertEqual((projected["power_save_mode"], projected["rendered_frames"]), (3, 1234))
        self.assertIsNone(self.inventory(self.state())["state"]["rendered_frames"])
        # V-NOTIFY-LOCK compares no frame under the compositor's idle fade.
        self.assertIsNone(self.inventory(self.state())["state"]["idle_blank_alpha"])
        faded = self.inventory(self.state() | {"idle_blank_alpha": 0.5})["state"]
        self.assertEqual(faded["idle_blank_alpha"], 0.5)


class OrcaUnreadyDiagnostic(unittest.TestCase):
    def run_probe(self, *, locked=False, changed=False, executable="/usr/bin/python3.14",
                  uid=1000, package="python", oversized=False, replaced=False):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        fn = next(n for n in ast.parse(source.read_text()).body
                  if isinstance(n, ast.FunctionDef) and n.name == "orca_child_diagnostic")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for pid, parent, ticks in ((57, 87, 100), (87, 1, 90)):
                path = root / str(pid)
                path.mkdir()
                fields = ["S", str(parent)] + ["0"] * 17 + [str(ticks)]
                (path / "stat").write_text(f"{pid} (private process name) " + " ".join(fields))
            (root / "57/environ").write_bytes(b"x" * (128 * 1024 + 1) if oversized else
                b"WAYLAND_DISPLAY=wayland-0\0DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus\0SECRET=private-never-published\0")
            state_path = root / "state"
            state_path.write_text(json.dumps({"locked": changed, "screen_reader_pid": 57}))
            executable_reads = iter([57, 58 if replaced else 57])
            scope = {"pathlib": SimpleNamespace(Path=lambda path: root / str(path).split("/")[-1]),
                     "OWNER": SimpleNamespace(pw_uid=1000), "RUNTIME": "/run/user/1000",
                     "STATE": state_path, "os": SimpleNamespace(readlink=lambda path:
                         "/usr/bin/tuna-compositor" if path.parent.name == "87" else executable,
                         stat=lambda path: SimpleNamespace(st_dev=1, st_ino=next(executable_reads), st_size=100)),
                     "json": json, "subprocess": __import__("subprocess"),
                     "call": lambda *args: package,
                     "session_display": lambda pid: {87: "wayland-0"}[pid], **guest_identity()}
            # Keep genuine file reads; only controlled /proc path/UID/exec fixtures substitute.
            exec(compile(ast.Module(body=[fn], type_ignores=[]), str(source), "exec"), scope)
            original_stat = Path.stat
            def owned_stat(path, *args, **kwargs):
                value = original_stat(path, *args, **kwargs)
                if path.name in {"57", "87"}:
                    return SimpleNamespace(st_uid=uid if path.name == "57" else 1000)
                return value
            with patch.object(Path, "stat", owned_stat):
                result = scope["orca_child_diagnostic"]({"locked": locked}, 57)
            self.assertNotIn("private", json.dumps(result))
            return result

    def test_original_unready_child_is_observed_without_claiming_ready(self):
        result = self.run_probe()
        self.assertEqual(result["status"], "observed")
        self.assertEqual((result["pid"], result["parent_pid"], result["start_ticks"]), (57, 87, 100))
        self.assertTrue(result["display_matches_parent"])
        self.assertTrue(result["session_bus_matches"])
        self.assertNotIn("ready", result)

    def test_locked_does_not_read_process(self):
        self.assertEqual(self.run_probe(locked=True), {"status": "locked"})

    def test_lock_transition_discards_all_original_identity(self):
        self.assertEqual(self.run_probe(changed=True), {"status": "changed"})

    def test_arbitrary_executable_not_published(self):
        self.assertEqual(self.run_probe(executable="/private/secret"), {"status": "executable-refused"})

    def test_wrong_uid_refused(self):
        self.assertEqual(self.run_probe(uid=0), {"status": "principal-refused"})

    def test_wrong_package_refused(self):
        self.assertEqual(self.run_probe(package="private-package"), {"status": "package-refused"})

    def test_executed_inode_replacement_discards_identity(self):
        self.assertEqual(self.run_probe(replaced=True), {"status": "changed"})

    def test_oversized_environment_refused(self):
        self.assertEqual(self.run_probe(oversized=True), {"status": "malformed"})


class OrcaReadChurn(unittest.TestCase):
    """Transient guest churn during Orca start/stop is not a read failure (#543)."""
    SOURCE = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"

    def load(self, name, scope):
        fn = next(n for n in ast.parse(self.SOURCE.read_text()).body
                  if isinstance(n, ast.FunctionDef) and n.name == name)
        exec(compile(ast.Module(body=[fn], type_ignores=[]), str(self.SOURCE), "exec"), scope)
        return scope[name]

    def test_inventory_skips_runuser_session_that_closed_mid_listing(self):
        def call(*args, check=True):
            if args[1] == "list-sessions":
                return "2 1000 tuna-test seat0 tty1\n73 1000 tuna-test - -"
            if args[2] == "73":
                if check:
                    raise lane.subprocess.CalledProcessError(1, list(args))
                return ""
            return "Id=2\nVTNr=2\nUser=1000\nType=wayland\nService=gdm-password\nClass=user"
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory, "state")
            state.write_text(json.dumps({k: None for k in (
                "locked", "windows", "focused", "active_workspace", "overview_open",
                "pointer_position", "native_relative_motion_count", "input_devices")}))
            empty_proc = Path(directory, "proc")
            empty_proc.mkdir()
            scope = {"json": json, "STATE": state, "call": call, "os": lane.os,
                     "OWNER": SimpleNamespace(pw_uid=1000), "LOGIN_SERVICE": "gdm-password",
                     "pathlib": SimpleNamespace(Path=lambda path: empty_proc),
                     "classify_pam_helpers": lambda _: (None, []), "pam_process_snapshot": lambda: []}
            result = self.load("inventory", with_owner_login_session(scope))()
        self.assertEqual(result["session"]["Id"], "2")

    def observe(self, owner_after_failure):
        def call(*args, user=False, check=True):
            if "GetNameOwner" in args:
                observe.lookups += 1
                if args[-1] != "org.gnome.Orca1.Service":
                    return ""
                return 's ":1.9"' if observe.lookups <= 2 else owner_after_failure
            if args[0] == "gsettings":
                return "true"
            return "orca 51.0-2"
        def owned(*_):
            raise lane.subprocess.CalledProcessError(1, ["busctl"])
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory, "state")
            state.write_text(json.dumps({"screen_reader_pid": 41, "screen_reader_state": "starting"}))
            scope = {"json": json, "STATE": state, "call": call, "shlex": shlex,
                     "subprocess": lane.subprocess, "owned_orca_observation": owned,
                     "orca_child_diagnostic": lambda *_: {"status": "observed"}}
            observe = self.load("orca_observation", scope)
            observe.lookups = 0
            return observe()

    def test_owner_vanishing_mid_read_is_an_unready_snapshot(self):
        result = self.observe("")
        self.assertEqual((result["ready"], result["owner"], result["owner_changed"]), (False, None, True))

    def test_failure_against_unchanged_owner_still_errors(self):
        with self.assertRaises(lane.subprocess.CalledProcessError):
            self.observe('s ":1.9"')


class SleepAuthRetirementTests(unittest.TestCase):
    def setUp(self):
        self.snapshot = {'state': {'locked': True, 'auth_owner': {
            'outer_pending': True, 'epoch': 7,
            'attempt': {'serial': 9, 'epoch': 7, 'origin': {'connection': 4, 'request': 12}}}},
            'processes': [{'executable': 'tuna-compositor', 'pid': 600, 'start_ticks': 1500}]}
        self.expected = lane.sleep_auth_attempt(self.snapshot)
        self.event = {'pid': 600, 'joined_ok': True, 'backend_accepted': True, 'reported_ok': True,
                      'applied': False, 'attempt_serial': 9, 'attempt_epoch': 7, 'current_epoch': 8,
                      'origin': {'connection': 4, 'request': 12}, 'origin_live': True, 'locked_after': True}
        self.denial = 'tuna-shell-gtk: lock command result applied=false request_id=12'

    def trace(self, event=None, denial=None):
        return ('journal tuna-compositor: lock authentication retired '
                + json.dumps(self.event if event is None else event) + '\n'
                + (self.denial if denial is None else denial) + '\n')

    def test_exact_pending_attempt_accepted_join_stale_epoch_and_shell_denial(self):
        self.assertEqual(lane.stale_sleep_auth_retirement(self.trace(), self.expected, 8), self.event)
        self.assertEqual(self.expected['start_ticks'], 1500)

    def test_wrong_password_panic_unreported_applied_dead_origin_or_unlocked_refused(self):
        for key, value in [('backend_accepted', False), ('joined_ok', False), ('reported_ok', False),
                           ('applied', True), ('origin_live', False), ('locked_after', False)]:
            with self.subTest(key=key):
                self.assertIsNone(lane.stale_sleep_auth_retirement(self.trace({**self.event, key: value}), self.expected, 8))

    def test_same_epoch_wrong_current_epoch_and_unrelated_attempt_refused(self):
        for event, current in [({**self.event, 'current_epoch': 7}, 7), (self.event, 9),
                               ({**self.event, 'attempt_serial': 10}, 8),
                               ({**self.event, 'pid': 601}, 8),
                               ({**self.event, 'origin': {'connection': 5, 'request': 12}}, 8),
                               ({**self.event, 'origin': {'connection': 4, 'request': 13}}, 8)]:
            self.assertIsNone(lane.stale_sleep_auth_retirement(self.trace(event), self.expected, current))

    def test_missing_malformed_wrong_type_extra_fields_and_duplicate_retirement_refused(self):
        for trace in ['', self.denial, 'tuna-compositor: lock authentication retired {broken',
                      self.trace({k: v for k, v in self.event.items() if k != 'backend_accepted'}),
                      self.trace({**self.event, 'backend_accepted': 1}),
                      self.trace({**self.event, 'attempt_serial': True}),
                      self.trace({**self.event, 'origin': None}),
                      self.trace({**self.event, 'extra': True}), self.trace() + self.trace(),
                      'lock authentication finished accepted=true applied=false\n' + self.denial]:
            self.assertIsNone(lane.stale_sleep_auth_retirement(trace, self.expected, 8))

    def test_shell_missing_wrong_request_or_success_refused(self):
        for denial in ['', self.denial.replace('12', '13'), self.denial.replace('false', 'true'),
                       'tuna-shell-gtk: lock command result applied=false']:
            self.assertIsNone(lane.stale_sleep_auth_retirement(self.trace(denial=denial), self.expected, 8))

    def test_pre_sleep_snapshot_missing_not_pending_or_bad_identity_refused(self):
        import copy
        snapshots = []
        for field, value in [('attempt', None), ('outer_pending', False), ('epoch', True), ('epoch', 8)]:
            changed = copy.deepcopy(self.snapshot); changed['state']['auth_owner'][field] = value; snapshots.append(changed)
        for field, value in [('serial', True), ('epoch', 0), ('origin', None)]:
            changed = copy.deepcopy(self.snapshot); changed['state']['auth_owner']['attempt'][field] = value; snapshots.append(changed)
        changed = copy.deepcopy(self.snapshot); changed['processes'] *= 2; snapshots.append(changed)
        changed = copy.deepcopy(self.snapshot); changed['state']['locked'] = False; snapshots.append(changed)
        for snapshot in snapshots:
            with self.assertRaises(ValueError):
                lane.sleep_auth_attempt(snapshot)


class PrivatePamSleepControls(unittest.TestCase):
    def setUp(self):
        self.legacy = SleepAuthRetirementTests()
        self.legacy.setUp()
        self.expected = self.legacy.expected
        self.desktop = dict(pid=600, uid=1000, ppid=2, pgrp=2, start_ticks=1500,
                            executable="tuna-compositor", exe_device=1, exe_inode=77)
        self.helper = dict(self.desktop, pid=700, ppid=600, pgrp=700, start_ticks=1700)
        # pam_exec's child calls setsid() before exec: it leads its own group.
        self.delay = dict(self.helper, pid=701, ppid=700, pgrp=701, start_ticks=1800, executable="sleep", exe_inode=78)
        self.observed = {"real_pam_delay_running": True, "compositor": self.desktop,
                         "helpers": [self.helper], "delays": [self.delay],
                         "auth_owner": self.legacy.snapshot["state"]["auth_owner"]}
        self.original = lane.sleep_auth_helper_observation(self.observed, self.legacy.snapshot)
        self.physical = dict(helper_absent=True, delay_absent=True, owned_group_members=[], original=self.original)
        self.event = dict(pid=600, joined_ok=True, retired=True, authenticated=False,
                          denied=True, cancel_requested=True, reported_ok=False, applied=False,
                          attempt_serial=9, attempt_epoch=7, current_epoch=8,
                          origin=dict(connection=4, request=12), locked_after=True)

    def trace(self, event=None, denial=None):
        return ('gdm-wayland-session[600]: tuna-compositor: lock authentication owned retirement '
                + json.dumps(self.event if event is None else event) + '\n'
                + 'gdm-wayland-session[601]: ' + (self.legacy.denial if denial is None else denial))

    def fragmented_trace(self, event=None):
        # Run 39584168097 sheared the JSON after {, "applied and ".
        # Sanitized identities; unrelated processes interleave both records.
        payload = json.dumps(self.event if event is None else event,
                             sort_keys=True, separators=(',', ':'))
        return '\n'.join([
            'gdm-wayland-session[601]: tuna-shell-gtk: lock command result applied=',
            'gdm-wayland-session[600]: tuna-compositor: lock authentication owned retirement {',
            'NetworkManager[702]: state changed',
            'gdm-wayland-session[602]: tuna-ibus-bridge: text field ',
            'gdm-wayland-session[600]: "applied',
            'gdm-wayland-session[601]: false request_id=',
            'gdm-wayland-session[602]: focused',
            'gdm-wayland-session[600]: "',
            'gdm-wayland-session[601]: 12',
            'gdm-wayland-session[600]: ' + payload[len('{"applied"'):],
        ])

    def test_fragmented_interleaved_retirement_and_denial_reassemble(self):
        serial = self.fragmented_trace()
        records = lane.session_records(serial)
        self.assertEqual(len(records), 3)
        self.assertIn(self.legacy.denial, records)
        self.assertIn('tuna-ibus-bridge: text field focused', records)
        self.assertLess(sum(map(len, records)), len(serial))
        self.assertEqual(self.match(trace=serial), self.event)

    def test_fragmented_wrong_identity_or_retirement_still_refused(self):
        for key, value in [('pid', 601), ('attempt_serial', 10), ('attempt_epoch', 6),
                           ('current_epoch', 9), ('origin', {'connection': 5, 'request': 12}),
                           ('origin', {'connection': 4, 'request': 13}), ('retired', False),
                           ('denied', False), ('authenticated', True), ('applied', True)]:
            with self.subTest(key=key, value=value):
                self.assertIsNone(self.match(trace=self.fragmented_trace({**self.event, key: value})))

    def test_fragmented_incomplete_malformed_duplicate_or_mixed_records_refused(self):
        serial = self.fragmented_trace()
        incomplete = serial.rsplit('\n', 1)[0]
        invalid = [incomplete, incomplete + '\n' + self.trace(),
                   serial.replace('"retired":true}', '"retired":tru}'),
                   serial + '\n' + self.trace(),
                   serial.replace('gdm-wayland-session[600]: :false', 'gdm-wayland-session[603]: :false'),
                   serial.replace('gdm-wayland-session[600]: "applied', 'gdm-wayland-session[603]: "applied'),
                   serial.replace('gdm-wayland-session[600]: "applied',
                                  'gdm-wayland-session[600]: tuna-compositor: unrelated record\n'
                                  'gdm-wayland-session[600]: "applied'),
                   serial.replace('gdm-wayland-session[601]: 12', 'gdm-wayland-session[603]: 12')]
        for trace in invalid:
            with self.subTest(trace=trace):
                self.assertIsNone(self.match(trace=trace))

    def test_same_pid_library_lines_stay_separate_records(self):
        # Runs 40822024326 and 40468688011: on wake the compositor's own
        # libinput handler logged right after its owned-retirement receipt;
        # glued on, the receipt never parsed and the 25 s retirement window
        # expired on its last inventory poll. The compositor's Orca child
        # diagnostic is another whole record on the same stderr.
        libinput = ('libinput error: event0  - Power Button: client bug: event processing '
                    'lagging behind by 644ms, your system is too slow')
        mesa = 'MESA-EGL: warning: egl: failed to create dri2 screen'
        orca = 'TUNA_ORCA_DIAGNOSTIC stage=child-exit pid=9813 attempt=0 code=-1 signal=9'
        serial = '\n'.join([self.trace(), 'gdm-wayland-session[600]: ' + libinput,
                            'gdm-wayland-session[600]: ' + mesa, 'gdm-wayland-session[600]: ' + orca])
        records = lane.session_records(serial)
        for line in (libinput, mesa, orca):
            self.assertIn(line, records)
        self.assertEqual(self.match(trace=serial), self.event)
        for line in (libinput, orca):
            fragmented = self.fragmented_trace() + '\n' + 'gdm-wayland-session[600]: ' + line
            self.assertEqual(self.match(trace=fragmented), self.event)
        # A sheared piece of a Tuna record is still its continuation.
        self.assertEqual(lane.session_records('gdm-wayland-session[600]: tuna-compositor: \n'
                                              'gdm-wayland-session[600]: libinput: scroll-wheel emulation rejected'),
                         ['tuna-compositor: libinput: scroll-wheel emulation rejected'])

    def match(self, trace=None, original=None, physical=None, current=8):
        return lane.cancelled_sleep_auth_retirement(self.trace() if trace is None else trace,
            self.expected, current, self.original if original is None else original,
            self.physical if physical is None else physical)

    def test_original_helper_delay_and_canceled_actual_retired_false_positive(self):
        self.assertEqual(self.match(), self.event)

    def test_no_helper_arbitrary_sleep_or_wrong_original_attempt_refused(self):
        import copy
        changes = [dict(self.observed, real_pam_delay_running=False),
                   dict(self.observed, helpers=[]), dict(self.observed, delays=[]),
                   dict(self.observed, delays=[dict(self.delay, ppid=600)]),
                   dict(self.observed, delays=[dict(self.delay, pgrp=700)]),
                   dict(self.observed, helpers=[dict(self.helper, exe_inode=78)]),
                   dict(self.observed, helpers=[dict(self.helper, pgrp=600)]),
                   dict(self.observed, helpers=[dict(self.helper, uid=1001)]),
                   dict(self.observed, compositor=dict(self.desktop, start_ticks=1501)),
                   dict(self.observed, helpers=[self.helper, self.helper]),
                   dict(self.observed, delays=[dict(self.delay, pid=True)])]
        changed = copy.deepcopy(self.observed); changed['auth_owner']['attempt']['serial'] = 10; changes.append(changed)
        for value in changes:
            with self.subTest(value=value), self.assertRaises(ValueError):
                lane.sleep_auth_helper_observation(value, self.legacy.snapshot)
        for original in ({}, dict(self.original, helper=None), dict(self.original, attempt={**self.expected, 'serial':10})):
            self.assertIsNone(self.match(original=original))

    def test_cancel_without_retirement_unretired_success_unlock_or_wrong_receipt_refused(self):
        for key, value in [('joined_ok',False), ('retired',False), ('authenticated',True),
                           ('denied',False), ('cancel_requested',False), ('reported_ok',True),
                           ('applied',True), ('locked_after',False), ('attempt_serial',10),
                           ('attempt_epoch',6), ('current_epoch',7), ('pid',601), ('retired',1),
                           ('origin',{'connection':5,'request':12})]:
            with self.subTest(key=key):
                self.assertIsNone(self.match(trace=self.trace({**self.event,key:value})))
        self.assertIsNone(self.match(current=9))
        for physical in [dict(self.physical,helper_absent=False), dict(self.physical,delay_absent=False),
                         dict(self.physical,owned_group_members=[dict(pid=702,start_ticks=1801)]),
                         dict(self.physical,original=dict(self.original,helper=dict(self.helper,start_ticks=1800))), {},
                         dict(self.physical,helper_absent=1)]:
            self.assertIsNone(self.match(physical=physical))

    def test_missing_malformed_duplicate_or_wrong_shell_denial_refused(self):
        for trace in ['', self.legacy.trace(), self.trace()+ '\n'+self.trace(),
                      'tuna-compositor: lock authentication owned retirement {broken',
                      self.trace({**self.event,'extra':True}),
                      self.trace({key:value for key,value in self.event.items() if key != 'retired'}),
                      self.trace(denial=''), self.trace(denial=self.legacy.denial.replace('12','13')),
                      self.trace(denial=self.legacy.denial.replace('false','true'))]:
            self.assertIsNone(self.match(trace=trace))

    # The lock conversation (#366): the password conversation owns the
    # common Slot attempt and its begin request gets the shell's denial.
    CONVERSATION_DENIAL = 'tuna-shell-gtk: lock auth result service=password request=12 applied=false'

    def conversation_snapshot(self):
        import copy
        snapshot = copy.deepcopy(self.legacy.snapshot)
        owner = snapshot['state']['auth_owner']
        owner['outer_pending'] = False
        owner['conversations'] = {'password': True, 'fingerprint': False,
                                  'fingerprint_slot': False, 'winner': False}
        return snapshot

    def test_conversation_pending_attempt_and_its_denial_accepted(self):
        snapshot = self.conversation_snapshot()
        self.assertEqual(lane.sleep_auth_attempt(snapshot), self.expected)
        observed = dict(self.observed, auth_owner=snapshot['state']['auth_owner'])
        self.assertEqual(lane.sleep_auth_helper_observation(observed, snapshot), self.original)
        self.assertEqual(self.match(trace=self.trace(denial=self.CONVERSATION_DENIAL)), self.event)

    def test_conversation_not_pending_or_wrong_denial_refused(self):
        snapshot = self.conversation_snapshot()
        for conversations in [None, {}, {'password': False}, {'password': 1}, []]:
            snapshot['state']['auth_owner']['conversations'] = conversations
            with self.subTest(conversations=conversations), self.assertRaises(ValueError):
                lane.sleep_auth_attempt(snapshot)
        for denial in [self.CONVERSATION_DENIAL.replace('12', '13'),
                       self.CONVERSATION_DENIAL.replace('false', 'true'),
                       self.CONVERSATION_DENIAL.replace('password', 'fingerprint')]:
            with self.subTest(denial=denial):
                self.assertIsNone(self.match(trace=self.trace(denial=denial)))

    def production(self):
        source = Path(__file__).resolve().parents[2] / 'packaging/marlin/vm-lane/tuna-vm-lifecycle'
        wanted = {'auth_process','public_auth_identity','classify_pam_helpers','pam_process_snapshot','delayed_auth_state','auth_retirement_state'}
        nodes = [node for node in ast.parse(source.read_text()).body if isinstance(node,ast.FunctionDef) and node.name in wanted]
        scope = dict(pathlib=__import__('pathlib'), os=__import__('os'), json=json,
                     OWNER=SimpleNamespace(pw_uid=1000), PAM_HELPER_FLAG=b'--internal-pam-conversation',
                     **guest_identity())
        exec(compile(ast.Module(body=nodes,type_ignores=[]),str(source),'exec'),scope)
        return scope

    def test_actual_production_helper_classifier_rejects_wrong_fixed_flag_parent_inode_and_uid(self):
        scope = self.production()
        def private(row, flag=False):
            return dict(row,_marked=flag,_private=flag,_state='S')
        desktop, helper = private(self.desktop), private(self.helper,True)
        self.assertEqual(scope['classify_pam_helpers']([desktop,helper]),(desktop,[helper]))
        for bad in [dict(helper,_private=False), dict(helper,ppid=999), dict(helper,exe_inode=78),
                    dict(helper,uid=1001), dict(helper,pgrp=600), dict(helper,_state='Z')]:
            self.assertEqual(scope['classify_pam_helpers']([desktop,bad])[1],[])
        self.assertEqual(scope['classify_pam_helpers']([desktop,dict(desktop,pid=601),helper]),(None,[]))

    def test_actual_production_process_reader_and_absence_reject_pid_replacement_and_zombie(self):
        import os, pathlib
        scope = self.production()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root/'tuna-compositor'; binary.write_bytes(b'owned controlled file')
            def process(pid,parent,group,ticks,args):
                path=root/str(pid); path.mkdir()
                fields=['S',str(parent),str(group)]+['0']*16+[str(ticks)]
                (path/'stat').write_text(f'{pid} (controlled) '+ ' '.join(fields))
                (path/'cmdline').write_bytes(args)
                (path/'exe').symlink_to(binary)
            process(600,2,2,1500,b'/usr/bin/tuna-compositor\0')
            process(700,600,700,1700,b'/proc/self/fd/11\0--internal-pam-conversation\0')
            def proc_path(path):
                return root if path=='/proc' else root/str(path).split('/')[-1]
            scope['pathlib']=SimpleNamespace(Path=proc_path)
            scope['OWNER']=SimpleNamespace(pw_uid=os.getuid())
            scope['auth_process'].__globals__['pathlib']=scope['pathlib']
            desktop=scope['auth_process'](600); helper=scope['auth_process'](700)
            self.assertFalse(desktop['_private']); self.assertTrue(helper['_private'])
            expected=dict(compositor=scope['public_auth_identity'](desktop),helper=scope['public_auth_identity'](helper),delay=dict(self.delay),attempt=self.expected)
            # A missing exe while /proc/<pid> still exists is not PID absence.
            (root/'700/exe').unlink()
            absent=scope['auth_retirement_state'](expected)
            self.assertFalse(absent['helper_absent']); self.assertTrue(absent['owned_group_members'])
            (root/'700/exe').symlink_to(binary)
            # An orphan the kernel reparented (ppid 600 -> 1) is the same
            # process, present rather than absent, never a replacement.
            (root/'700/stat').write_text('700 (controlled) '+ ' '.join(['S','1','700']+['0']*16+['1700']))
            present=scope['auth_retirement_state'](expected)
            self.assertFalse(present['helper_absent']); self.assertTrue(present['owned_group_members'])
            (root/'700/stat').write_text('700 (controlled) '+ ' '.join(['S','600','700']+['0']*16+['1701']))
            with self.assertRaisesRegex(RuntimeError,'PID was replaced'):
                scope['auth_retirement_state'](expected)
            (root/'700/stat').write_text('700 (controlled) '+ ' '.join(['S','1','600']+['0']*16+['1700']))
            with self.assertRaisesRegex(RuntimeError,'PID was replaced'):
                scope['auth_retirement_state'](expected)

    def test_runtime_observer_is_typed_retired_and_legacy_accepted_epoch_control_preserved(self):
        source=Path(__file__).resolve().parents[2]/'crates/compositor/src/runtime.rs'
        text=source.read_text()
        self.assertIn('let cancel_requested = worker.cancel.is_canceled();',text)
        self.assertIn('"retired":matches!(result, crate::pam_backend::Verification::Retired { .. })',text)
        self.assertIn('"cancel_requested":cancel_requested',text)
        self.assertEqual(lane.stale_sleep_auth_retirement(self.legacy.trace(),self.expected,8),self.legacy.event)


class AuthFailClosedRefusal(unittest.TestCase):
    """V-AUTH-FAIL-CLOSED: the correct password answers a question of the
    deny stack's own conversation, pam_unix accepts it and pam_deny refuses."""

    PREFIX = "[  984.7] /usr/lib/gdm-wayland-session[1661]: tuna-compositor: lock conversation "
    DENIED = ("[  987.7] /usr/lib/gdm-wayland-session[1772]: tuna-shell-gtk: lock auth result "
              "service=password request=252 applied=false\n")

    def event(self, **fields):
        return self.PREFIX + json.dumps({"service": "password", "request": 252, "connection": 1,
                                         "epoch": 23, "locked": True, **fields}) + "\n"

    def serial(self, *middle, asked=True):
        lines = [self.event(event="begin")]
        if asked:
            lines += [self.event(event="query", secret=True, sent=True, sequence=1),
                      self.event(event="answer", sequence=1)]
        return "".join(lines + list(middle) + [
            self.event(event="retired", retired=True, authenticated=False, canceled=False),
            self.event(event="problem", sent=True), self.DENIED])

    def test_the_answered_correct_password_refused_by_policy_passes(self):
        self.assertIs(lane.correct_password_denied(self.serial(), 252), True)

    def test_a_refusal_without_the_password_reaching_pam_fails(self):
        # Run 46213539801: `pam_deny` alone asked nothing, so requests
        # 252..260 were refused before any password was answered.
        self.assertIs(lane.correct_password_denied(self.serial(asked=False), 252), False)
        self.assertIs(lane.correct_password_denied(self.serial(), 254), False)

    def test_a_failed_password_check_fails(self):
        for check in ("[  985.0] gdm-password][48001]: pam_unix(gdm-password:auth): authentication failure; "
                      "logname=tuna-test uid=0 euid=0 tty=/dev/tty1 ruser= rhost=  user=tuna-test\n",
                      "[  985.0] unix_chkpwd[48002]: password check failed for user (tuna-test)\n"):
            with self.subTest(check=check):
                self.assertIs(lane.correct_password_denied(self.serial(check), 252), False)

    def test_a_cancelled_or_authenticated_conversation_or_a_malformed_receipt_fails(self):
        cancelled = self.serial().replace('"canceled": false', '"canceled": true')
        accepted = self.serial().replace('"authenticated": false', '"authenticated": true')
        self.assertIs(lane.correct_password_denied(cancelled, 252), False)
        self.assertIs(lane.correct_password_denied(accepted, 252), False)
        self.assertIsNone(lane.correct_password_denied(self.PREFIX + "{\n" + self.serial(), 252))


class ShippedSnapshotInventory(unittest.TestCase):
    # Run 37696030597: the graphical PAM login produced a real login
    # session, yet every inventory() probe failed because the published
    # tuna-desktop 0.1.0-2 snapshot predates the newer instrumentation keys.
    # Session detection must not hard-require keys the shipped binary
    # never emits.
    SHIPPED_STATE = {"locked": False, "windows": [], "focused": None,
                     "active_workspace": 0, "overview_open": True}

    def run_inventory(self, state, sessions, prefix="tuna"):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        function = next(node for node in ast.parse(source.read_text()).body
                        if isinstance(node, ast.FunctionDef) and node.name == "inventory")
        uid = os.getuid()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            proc = root / "proc"
            (proc / "1234").mkdir(parents=True)
            identity = guest_identity(prefix)
            (root / identity["COMPOSITOR"]).touch()
            (proc / "1234/exe").symlink_to(root / identity["COMPOSITOR"])
            fields = ["S", "1"] + ["0"] * 17 + ["4242"]
            (proc / "1234/stat").write_text(f"1234 ({identity['COMPOSITOR_COMM']}) " + " ".join(fields))
            state_path = root / "tuna-vm-state.json"
            state_path.write_text(json.dumps(state))
            descriptions = {
                "1": "Id=1\nVTNr=1\nUser=959\nType=wayland\nService=gdm-launch-environment\nClass=greeter",
                "3": (f"Id=3\nVTNr=2\nUser={uid}\nType=wayland\n"
                      "Service=gdm-password\nClass=user"),
                "4": (f"Id=4\nVTNr=\nUser={uid}\nType=unspecified\n"
                      "Service=systemd-user\nClass=manager"),
            }
            def fake_call(*args, **kwargs):
                if args[:2] == ("loginctl", "list-sessions"):
                    return "".join(f"{sid} {line}\n" for sid, line in sessions)
                if args[:2] == ("loginctl", "show-session"):
                    return descriptions[args[2]]
                raise AssertionError(f"unexpected probe: {args}")
            import pathlib as real_pathlib
            scope = {"json": json, "os": os,
                     "pathlib": SimpleNamespace(
                         Path=lambda path: proc if str(path) == "/proc" else real_pathlib.Path(path)),
                     "OWNER": SimpleNamespace(pw_uid=uid, pw_name="tuna-test"),
                     "LOGIN_SERVICE": "gdm-password",
                     "RUNTIME": f"/run/user/{uid}", "STATE": state_path,
                     "call": fake_call, **identity,
                     # Owned PAM helper accounting is proven by PrivatePamSleepControls.
                     "classify_pam_helpers": lambda _: (None, []), "pam_process_snapshot": lambda: []}
            exec(compile(ast.Module(body=[function], type_ignores=[]), str(source), "exec"),
                 with_owner_login_session(scope))
            return scope["inventory"]()

    def test_shipped_snapshot_without_newer_keys_still_detects_session(self):
        uid = os.getuid()
        result = self.run_inventory(dict(self.SHIPPED_STATE), [
            ("1", "959 greeter seat0 tty1"),
            ("3", f"{uid} tuna-test seat0 tty1"),
            ("4", f"{uid} tuna-test - -"),
        ])
        self.assertEqual(result["session"]["Id"], "3")
        self.assertEqual(result["session"]["Service"], "gdm-password")
        self.assertEqual(result["session_uid"], uid)
        self.assertTrue(any(p["executable"] == "tuna-compositor" for p in result["processes"]))
        self.assertTrue(result["state"]["overview_open"])
        self.assertIsNone(result["state"]["pointer_position"])
        self.assertIsNone(result["state"]["native_relative_motion_count"])
        self.assertIsNone(result["state"]["sleep_delay"])

    def test_inventory_reports_the_compositor_sleep_delay_record(self):
        uid = os.getuid()
        record = {"held": True, "prepared": 0, "released_locked": 0,
                  "released_unlocked": 0, "overrun": 0}
        result = self.run_inventory({**self.SHIPPED_STATE, "sleep_delay": record}, [
            ("3", f"{uid} tuna-test seat0 tty1"),
        ])
        self.assertEqual(result["state"]["sleep_delay"], record)

    def test_historical_archive_inventory_reports_actual_retired_executable(self):
        # Inventory reports archival identities verbatim; it does not qualify them.
        uid = os.getuid()
        result = self.run_inventory(dict(self.SHIPPED_STATE), [
            ("1", "959 greeter seat0 tty1"),
            ("3", f"{uid} tuna-test seat0 tty1"),
        ], prefix="roost")  # tuna-rename: keep
        self.assertEqual(result["session"]["Id"], "3")
        self.assertEqual([p["executable"] for p in result["processes"]],
                         ["roost-compositor"])  # tuna-rename: keep

    def test_missing_owner_session_still_rejected(self):
        uid = os.getuid()
        state = {**self.SHIPPED_STATE, "pointer_position": [0, 0],
                 "native_relative_motion_count": 0}
        with self.assertRaisesRegex(RuntimeError, "expected exactly one gdm-password user session"):
            self.run_inventory(state, [("4", f"{uid} tuna-test - -")])


class CurrentGuestIdentity(unittest.TestCase):
    # tuna-rename: keep-begin
    def test_serial_never_rewrites_retired_binary_names_into_current_evidence(self):
        retired = ("session[9]: roost-compositor: drm: output Virtual-1 1280x800\n"
                   "session[9]: roost-shell-gtk: keybindings: 64 grabs\n")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "serial.log"
            path.write_text("\x1b[0m" + retired)
            actual = lane.read_text(path)
        self.assertEqual(actual, retired)
        self.assertNotRegex(actual, lane.DRM_RE)
        self.assertNotRegex(actual, lane.SHELL_RE)

    def test_current_authentication_requires_actual_current_executable(self):
        process = {"pid": 11, "uid": 1000, "ppid": 10, "pgrp": 11,
                   "start_ticks": 123, "exe_device": 1, "exe_inode": 987,
                   "executable": "tuna-compositor"}
        self.assertEqual(lane.checked_auth_process(process, "tuna-compositor"), process)
        for retired in ("roost-compositor", "roost-shell-gtk"):
            with self.subTest(executable=retired), self.assertRaises(ValueError):
                lane.checked_auth_process({**process, "executable": retired}, "tuna-compositor")


LIFECYCLE_SOURCE = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"


def lifecycle_scope(*names, **extra):
    """Execute the named lifecycle functions/constants without its guest globals."""
    tree = ast.parse(LIFECYCLE_SOURCE.read_text())
    nodes = [n for n in tree.body if (isinstance(n, ast.FunctionDef) and n.name in names)
             or (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id in names
                                                     for t in n.targets))]
    scope = {"os": os, "pathlib": __import__("pathlib"), **extra}
    exec(compile(ast.Module(body=nodes, type_ignores=[]), str(LIFECYCLE_SOURCE), "exec"), scope)
    return scope


# Session entries as ghcr.io/tuna-os/marlin@sha256:d9959d1a… (amd64
# a09b2bb7…, 2026-10-28) ships them: tunaOS's tuna-hide-other-sessions.sh
# appends NoDisplay=true to GNOME's entry; the package's hidden one-release
# compatibility session keeps the old name; GDM's own greeter sessions are
# NoDisplay.
PUBLISHED_SESSIONS = {
    "usr/share/wayland-sessions/tuna.desktop":
        "[Desktop Entry]\nName=Tuna Desktop\nExec=tuna-session\nTryExec=tuna-session\nType=Application\n",
    # tuna-rename: keep-begin
    "usr/share/wayland-sessions/roost.desktop":
    # tuna-rename: keep-end
        "[Desktop Entry]\nName=Tuna Desktop\nExec=tuna-session\nTryExec=tuna-session\nNoDisplay=true\n",
    "usr/share/wayland-sessions/gnome.desktop":
        "[Desktop Entry]\nName=GNOME\nName[de]=GNOME\nExec=/usr/bin/gnome-session\n"
        "TryExec=/usr/bin/gnome-session\nType=Application\n\nNoDisplay=true\n",
    "usr/share/gdm/greeter/wayland-sessions/gnome-greeter.desktop":
        "[Desktop Entry]\nName=GNOME Greeter\nExec=gnome-session --session gnome-login\n"
        "TryExec=gnome-session\nNoDisplay=true\n",
}


class GdmSessionList(unittest.TestCase):
    """tunaOS#3438 moved marlin:tuna to GDM. GDM 51.1 libgdm/gdm-sessions.c
    decides the offered list; gnome-shell 51.0 shows no session menu when
    exactly one session is offered."""
    NAMES = ("desktop_entry", "gdm_sessions", "GDM_SESSION_DIRS", "GDM_DATA_DIRS", "GDM_PATH")

    def offered(self, files, present=("tuna-session", "gnome-session", "/usr/bin/gnome-session")):
        scope = lifecycle_scope(*self.NAMES)
        with tempfile.TemporaryDirectory() as root:
            for name, text in files.items():
                path = Path(root, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            dirs = tuple(root + directory for directory in scope["GDM_SESSION_DIRS"])
            return scope["gdm_sessions"](dirs, which=lambda program: program if program in present else None)

    def test_published_image_offers_only_tuna_desktop(self):
        sessions = self.offered(PUBLISHED_SESSIONS)
        self.assertEqual(sessions, [["tuna", "Tuna Desktop"]])
        ok, detail = lane.greeter_list_ok({"sessions": sessions})
        self.assertTrue(ok, detail)

    def test_visible_gnome_session_fails_the_list(self):
        files = dict(PUBLISHED_SESSIONS)
        files["usr/share/wayland-sessions/gnome.desktop"] = files["usr/share/wayland-sessions/gnome.desktop"].replace(
            "NoDisplay=true\n", "")
        sessions = self.offered(files)
        self.assertEqual(sessions, [["gnome", "GNOME"], ["tuna", "Tuna Desktop"]])
        self.assertFalse(lane.greeter_list_ok({"sessions": sessions})[0])

    def test_tryexec_hidden_and_nameless_entries_are_not_offered(self):
        files = dict(PUBLISHED_SESSIONS)
        files["usr/share/wayland-sessions/tuna.desktop"] += "Hidden=true\n"
        self.assertEqual(self.offered(files), [])
        self.assertEqual(self.offered(PUBLISHED_SESSIONS, present=()), [])
        self.assertEqual(self.offered({"usr/share/wayland-sessions/x.desktop": "[Desktop Entry]\nExec=x\n"}), [])
        self.assertEqual(self.offered({"usr/share/wayland-sessions/x.desktop": "Name=X\n"}), [])

    def test_earlier_directory_wins_by_id_and_names_are_offered_once(self):
        files = dict(PUBLISHED_SESSIONS)
        files["usr/local/share/wayland-sessions/tuna.desktop"] = "[Desktop Entry]\nName=Tuna Desktop\nNoDisplay=true\n"
        self.assertEqual(self.offered(files), [])
        files = dict(PUBLISHED_SESSIONS)
        files["usr/share/xsessions/tuna-x.desktop"] = "[Desktop Entry]\nName=Tuna Desktop\nExec=tuna-session\n"
        self.assertEqual(self.offered(files), [["tuna", "Tuna Desktop"]])

    def test_missing_or_command_named_session_fails(self):
        for sessions in ([], None, [["tuna", "tuna-session"]], [["tuna", "Tuna Desktop"], ["tuna", "Tuna Desktop"]]):
            with self.subTest(sessions=sessions):
                self.assertFalse(lane.greeter_list_ok({"sessions": sessions})[0])

    def fallback(self, files, config, present=("tuna-session", "gnome-session", "/usr/bin/gnome-session")):
        scope = lifecycle_scope(*self.NAMES, "gdm_daemon_key", "gdm_fallback_session", "GDM_LAUNCH_DIRS")
        with tempfile.TemporaryDirectory() as root:
            for name, text in files.items():
                path = Path(root, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            conf = Path(root, "custom.conf")
            conf.write_text(config)
            dirs = tuple(root + directory for directory in scope["GDM_LAUNCH_DIRS"])
            return scope["gdm_fallback_session"](conf, dirs, which=lambda program: program if program in present else None)

    def test_published_default_session_key_still_starts_hidden_gnome(self):
        # Published marlin@sha256:d9959d1a… ships DefaultSession, which GDM
        # 51.1 never reads; run 40811792200 logged tuna-test in to GNOME.
        fallback = self.fallback(PUBLISHED_SESSIONS, "# GDM configuration storage\n\n[daemon]\n"
                                 "DefaultSession=tuna.desktop\n\n[security]\n")
        self.assertEqual(fallback, "gnome")
        ok, detail = lane.fallback_session_ok({"fallback_session": fallback})
        self.assertFalse(ok)
        self.assertIn("'gnome'", detail)

    def test_fallback_session_key_starts_tuna(self):
        fallback = self.fallback(PUBLISHED_SESSIONS, "[daemon]\nFallbackSession=tuna\n")
        self.assertEqual(fallback, "tuna")
        self.assertTrue(lane.fallback_session_ok({"fallback_session": fallback})[0])
        self.assertEqual(self.fallback(PUBLISHED_SESSIONS, "[security]\nFallbackSession=tuna\n"), "gnome")

    def test_unlaunchable_fallback_takes_first_launchable_sorted_id(self):
        files = dict(PUBLISHED_SESSIONS)
        files["usr/share/wayland-sessions/gnome.desktop"] += "Hidden=true\n"
        self.assertEqual(self.fallback(files, "[daemon]\n"), "gnome-greeter")
        self.assertEqual(self.fallback(files, "[daemon]\nFallbackSession=absent\n", present=("tuna-session",)),
                         "roost")  # tuna-rename: keep
        self.assertIsNone(self.fallback({}, "[daemon]\n"))
        self.assertFalse(lane.fallback_session_ok({})[0])


class SessionSliceGate(unittest.TestCase):
    """V-SESSION-SLICE: the compositor and shell run in the user manager's
    session.slice, the leader in logind's scope (himachal, 2026-12-15)."""

    LEADER = "/user.slice/user-1000.slice/session-2.scope"
    SCOPE = "/user.slice/user-1000.slice/user@1000.service/session.slice/tuna-session-2-2563.scope"

    def login(self, leaders, compositors, shells):
        return {"cgroups": {"tuna-session": leaders, "tuna-compositor": compositors,
                            "tuna-shell-gtk": shells}}

    def test_a_split_session_passes(self):
        ok, detail = lane.session_slice_ok(self.login([self.LEADER], [self.SCOPE], [self.SCOPE]))
        self.assertTrue(ok, detail)
        self.assertIn("session.slice/tuna-session-2-2563.scope", detail)
        # The shell may not have started when the login is admitted.
        self.assertTrue(lane.session_slice_ok(self.login([self.LEADER], [self.SCOPE], []))[0])

    def test_a_session_left_in_loginds_scope_fails(self):
        # Before the fix: tuna-session exec'd the compositor, so no leader
        # remained and the compositor and shell sat in session-2.scope.
        for login in (self.login([], [self.LEADER], [self.LEADER]),
                      self.login([self.LEADER], [self.LEADER], [self.LEADER]),
                      self.login([self.LEADER], [self.SCOPE], [self.LEADER]),
                      self.login([self.LEADER], [self.SCOPE.replace("session.slice", "app.slice")], []),
                      self.login([self.LEADER.replace("session-2", "session-3")], [self.SCOPE], []),
                      self.login([self.LEADER, self.LEADER], [self.SCOPE], []),
                      {}, None):
            with self.subTest(login=login):
                self.assertFalse(lane.session_slice_ok(login)[0])

    def test_the_guest_reports_cgroups_by_fixed_process_name(self):
        source = (Path(__file__).resolve().parents[2]
                  / "packaging/marlin/vm-lane/tuna-vm-lifecycle").read_text()
        self.assertIn('"cgroups": session_cgroups()', source)
        self.assertIn('for name in ("tuna-session", COMPOSITOR_COMM, SHELL_GTK[:15]):', source)
        lane_source = (Path(__file__).resolve().parents[2] / "scripts/tuna-vm-lane").read_text()
        self.assertIn("session_slice=not a.published", lane_source)


class FixtureLoginSession(unittest.TestCase):
    def fixture(self, name):
        return (Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane" / name).read_text()

    def test_both_fixtures_log_in_through_gdm_without_preselecting_a_session(self):
        tmpfiles = self.fixture("tuna-vm-gdm.tmpfiles")
        self.assertNotIn("Session=", tmpfiles)
        for name in ("Containerfile", "Containerfile.published"):
            with self.subTest(fixture=name):
                containerfile = self.fixture(name)
                self.assertIn("COPY packaging/marlin/vm-lane/tuna-vm-gdm.tmpfiles", containerfile)
                # The published fixture's RUN carries a --mount flag before its body.
                body = containerfile.split("mkdir -p /usr/share/tuna-vm", 1)[1]
                for absent in ("greetd", "gtkgreet", "cage", "systemctl disable gdm"):
                    self.assertNotIn(absent, body)
                for path in ("/usr/lib/pam.d/gdm-password", "/etc/gdm/custom.conf", "/etc/pam.d/tuna-lock",
                             "/usr/share/wayland-sessions/*.desktop", "sha256sum --check",
                             "display-manager.service)\" = /usr/lib/systemd/system/gdm.service"):
                    self.assertIn(path, containerfile)
                self.assertNotIn("AutomaticLogin", containerfile.replace("AutomaticLoginEnable|TimedLoginEnable", ""))
        # Fingerprint unlock's PAM service (#1162 F5) postdates the published
        # images, so only the current-build fixture hashes it.
        self.assertIn("/etc/pam.d/tuna-lock /etc/pam.d/tuna-lock-fingerprint", self.fixture("Containerfile"))

    def test_both_fixtures_install_the_guest_helpers_the_lifecycle_runs(self):
        # The strict published lifecycle (#994) runs the current build's probes:
        # run 41388914137 stopped at brightness-contract because the published
        # fixture lacked /usr/libexec/tuna-brightness-proof.
        helpers = set(re.findall(r'"(/usr/libexec/[^"]+)"', self.fixture("tuna-vm-lifecycle")))
        # The GDM trace serves only the current build's --fresh-accounts boot;
        # the bounded soak runs only on the published image; the native-session
        # modules (#1003) serve both images' `autotz` profile (#359); the
        # app-integration helper serves both images' --app-integration boot
        # (#404), so neither fixture may skip it; the colour consumer serves only the `colour` profile, whose
        # Containerfile.colour layer installs it from the native colour overlay.
        # The Core app modules serve only the native-core-apps row, whose
        # separate layer (Containerfile.core-apps, #1004) installs them over
        # the ordinary fixture. The fprintd mock serves only V-LOCK-FPRINT,
        # which the published lifecycle skips. V-RETENTION's timer shim (#356) serves both
        # lifecycles, so neither fixture may skip it.
        colour = "/usr/libexec/tuna-vm-colour"
        explicit_sync = "/usr/libexec/tuna-vm-explicit-sync"
        self.assertIn("COPY native-colour-overlay/usr/ /usr/", self.fixture("Containerfile.colour"))
        self.assertRegex(self.fixture("Containerfile.explicit-sync"),
                         r"(?m)^COPY (?:--\S+ )*\S+ " + re.escape(explicit_sync) + "$")
        overlay = (Path(__file__).resolve().parents[2] / "scripts/tuna-colour-build").read_text()
        self.assertIn("out / 'usr/libexec/tuna-vm-colour'", overlay)
        core = {"/usr/libexec/tuna-core-apps"}
        unused = {"Containerfile": {"/usr/libexec/tuna-soak/tuna-vm-soak", colour, explicit_sync} | core,
                  "Containerfile.published": {"/usr/libexec/tuna-vm-gdm-trace",
                                              "/usr/libexec/tuna-fprintd-mock",
                                              colour, explicit_sync} | core}
        # Orca's token-gated test presenter (orca-speech-trigger) reads the
        # runtime token this user environment generator writes.
        generator = "/usr/lib/systemd/user-environment-generators/90-tuna-vm-orca-token"
        core_layer = set(re.findall(r"^COPY \S+ (\S+)$", self.fixture("Containerfile.core-apps"), re.M))
        self.assertLessEqual(core, core_layer)
        for name, skipped in unused.items():
            with self.subTest(fixture=name):
                containerfile = self.fixture(name)
                # One source to a file, or several sources into a directory.
                installed = {path.rstrip("/") for path in
                             re.findall(r"^COPY (?:--\S+ )*\S+(?: \S+)* (\S+)$", containerfile, re.M)}
                self.assertLessEqual((helpers - skipped) | {generator}, installed)
                executable = containerfile.split("chmod 0755", 1)[1].split("&&", 1)[0]
                for path in ("/usr/libexec/tuna-vm-lifecycle", "/usr/libexec/tuna-vm-input",
                             "/usr/libexec/tuna-vm-shell-focus", generator):
                    self.assertIn(path, executable)

    def test_both_fixtures_install_the_helpers_the_desktop_gates_name(self):
        # #3818: the published lifecycle runs V-SETTINGS-BLUETOOTH too, so its
        # fixture needs the gate's emulated controller.
        named = set(re.findall(r'^[A-Z_]+ = "(/usr/libexec/tuna-[^"]+)"$',
                               self.fixture("tuna-vm-desktop-gates"), re.M))
        emulator = "/usr/libexec/tuna-vm-bt-emulator"
        self.assertIn(emulator, named)
        for name in ("Containerfile", "Containerfile.published"):
            with self.subTest(fixture=name):
                containerfile = self.fixture(name)
                installed = set(re.findall(r"^COPY (?:--\S+ )*\S+ (\S+)$", containerfile, re.M))
                self.assertLessEqual(named, installed)
                self.assertIn(emulator, containerfile.split("chmod 0755", 1)[1].split("&&", 1)[0].split())

    def test_both_fixtures_install_everything_the_app_integration_boot_names(self):
        # #404: the picker, sandbox, shortcuts and IME gates run on the
        # published image too, from CI fixtures alone.
        named = set(re.findall(r'^[A-Z_]+ = "(/usr/(?:libexec|share)/[^"]+)"$',
                               self.fixture("tuna-vm-app-integration"), re.M))
        self.assertLessEqual({"/usr/libexec/tuna-vm-picker", "/usr/libexec/tuna-vm-sandbox-client",
                              "/usr/libexec/tuna-vm-xcb-client",
                              "/usr/libexec/tuna-ibus-test-engine", "/usr/share/tuna-vm/flatpak-repo"}, named)
        # The Wayland clients of V-PROTOCOL-CLIENTS, V-VIEWPORTER and
        # V-SHORTCUT-INHIBIT come from the integration leg's own overlay; on an
        # image without it those gates fail, they are never skipped.
        for client in ("/usr/libexec/tuna-vm-protocol-probe", "/usr/libexec/tuna-vm-shortcut-inhibit-client"):
            self.assertRegex(self.fixture("Containerfile.protocol-clients"),
                             r"(?m)^COPY --chmod=0755 \S+ " + re.escape(client) + "$")
            self.assertIn(client, named)
            named.remove(client)
        named |= {"/usr/libexec/tuna-vm-app-integration", "/usr/share/tuna-vm-sandbox"}
        sources = set(re.findall(r"/build/tuna-vm-[a-z-]+\.c", self.fixture("tuna-vm-flatpak-build")))
        self.assertEqual(len(sources), 4)
        for name in ("Containerfile", "Containerfile.published"):
            with self.subTest(fixture=name):
                builder, final = re.split(r"(?m)^FROM \$\{BASE_IMAGE\}$", self.fixture(name))
                copied = dict(re.findall(r"^COPY (?:--\S+ )*(\S+) (\S+)$", builder, re.M))
                self.assertLessEqual(sources | {"/build/tuna-vm-flatpak-build"}, set(copied.values()))
                self.assertIn("TUNA_CI_ONLY=1 /build/tuna-vm-flatpak-build", builder)
                packages = re.search(r"(?:published-pacman|--noconfirm) (gcc [^&\\]+)", builder).group(1).split()
                self.assertLessEqual({"glib2", "flatpak", "ostree"}, set(packages))
                installed = {target: source for source, target in
                             re.findall(r"^COPY (?:--\S+ )*(\S+) (\S+)$", final, re.M)}
                self.assertLessEqual(named, set(installed))
                executable = final.split("chmod 0755", 1)[1].split("&&", 1)[0].split()
                root = Path(__file__).resolve().parents[2]
                for path in sorted(named):
                    source = root / installed[path]
                    # Built clients arrive 0755 and data keeps its mode; a repository
                    # script needs the bit in git or from the chmod.
                    if source.is_file() and not os.access(source, os.X_OK):
                        self.assertIn(path, executable)
                self.assertLessEqual({path for path in named if path.startswith("/usr/libexec/tuna-vm-")
                                      and (root / installed[path]).is_file()}, set(executable))
                # Its GTK windows paint in cairo draw functions.
                self.assertIn("set_draw_func", self.fixture("tuna-vm-app-integration"))
                self.assertIn("python-cairo", final.split("qemu-guest-agent", 1)[1].split("&&", 1)[0].split())

    def test_both_fixtures_install_everything_the_autotz_boot_names(self):
        # #359: V-AUTOTZ runs on the published image from CI fixtures alone.
        from vm_strip_image import GEOCLUE_POLICY, fixture_members
        observers = {path: source for path, source in fixture_members("autotz").items() if path != GEOCLUE_POLICY}
        self.assertEqual({Path(path).name for path in observers},
                         {"native_session.py", "autotz_guest.py", "autotz.py", "geoclue_fixture.py"})
        for name in ("Containerfile", "Containerfile.published"):
            with self.subTest(fixture=name):
                final = re.split(r"(?m)^FROM \$\{BASE_IMAGE\}$", self.fixture(name))[1]
                installed = {}
                for line in re.findall(r"(?m)^COPY (?:--\S+ )*(.+)$", final):
                    *sources, target = line.split()
                    for source in sources:
                        installed[target + Path(source).name if target.endswith("/") else target] = source
                self.assertLessEqual(observers.items(), installed.items())
                self.assertEqual(final.count("bash /run/tuna-vm-geocode-stub-build"), 1)
                self.assertIn("source=packaging/marlin/vm-lane/tuna-vm-geocode-stub-build,", final)
        # GeoClue, its policy and gsd are the image's own: a missing one fails
        # the gate, and the fixture account stays the non-admin control.
        published = "\n".join(line for line in self.fixture("Containerfile.published").splitlines()
                              if not line.lstrip().startswith("#"))
        for absent in ("geoclue-agent-policy", "/etc/geoclue", "gnome-settings-daemon", "wheel"):
            self.assertNotIn(absent, published)
        self.assertNotRegex(published, r"tuna-vm-published-pacman [^&]*geoclue")

    @unittest.skipUnless(shutil.which("openssl"), "needs the openssl command")
    def test_the_geocode_stub_authority_is_limited_to_its_one_host(self):
        stub = self.fixture("tuna-vm-geocode-stub-build")
        self.assertIn("nameConstraints=critical,permitted;DNS:nominatim.gnome.org", stub)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tools = root / "bin"
            tools.mkdir()
            for tool, body in (("update-ca-trust", "exit 0"),
                               ("trust", "echo '    label: Tuna VM geocode stub CA'")):
                (tools / tool).write_text("#!/bin/sh\n" + body + "\n")
                (tools / tool).chmod(0o755)
            script = stub.replace("/usr/share/", f"{root}/usr/share/").replace("/etc/ca-", f"{root}/etc/ca-")
            work = root / "tmp"
            work.mkdir()
            subprocess.run(["bash", "-c", script], check=True, capture_output=True, text=True,
                           env={**os.environ, "PATH": f"{tools}:{os.environ['PATH']}", "TMPDIR": str(work)})
            installed = root / "usr/share/tuna-vm/geocode-stub"
            anchor = root / "etc/ca-certificates/trust-source/anchors/tuna-vm-geocode-stub-ca.crt"
            self.assertEqual((installed / "key.pem").stat().st_mode & 0o777, 0o600)
            subprocess.run(["openssl", "verify", "-CAfile", str(anchor), str(installed / "cert.pem")],
                           check=True, capture_output=True)
            self.assertEqual(list(work.iterdir()), [], "the CA key outlived the build")

    def test_current_build_runs_tunaos_tuna_flavor_gdm_steps_in_manifest_order(self):
        containerfile = self.fixture("Containerfile")
        steps = ["tuna-greeter.sh", "tuna-gdm-smartcard.sh", "tuna-gdm-default-session.sh", "tuna-hide-other-sessions.sh"]
        positions = [containerfile.index(f"bash /tmp/tunaos/{step}") for step in steps]
        self.assertEqual(positions, sorted(positions))
        self.assertLess(containerfile.index("Name=Tuna Desktop/'"), positions[0])
        self.assertLess(positions[-1], containerfile.index("> /usr/share/tuna-vm/shipped-payload.sha256"))
        self.assertEqual(sorted(p.name for p in (Path(__file__).resolve().parents[2]
                                                 / "packaging/marlin/vm-lane/tunaos").iterdir()),
                         sorted(steps + ["tuna-sssd.sysusers"]))
        # sssd's pinned gid exists before the package creates the user.
        self.assertLess(containerfile.index("systemd-sysusers 00-tunaos-sssd.conf"),
                        containerfile.index(" sssd opensc pcsclite ccid"))

    def test_tunaos_steps_use_installed_gdm_for_global_template_policy(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tunaos"
        cases = (
            ("usr/sbin/gdm", "GDM 48.0", True, "tuna"),
            ("usr/bin/gdm", "GDM 50.0", True, "tuna"),
            ("usr/bin/gdm", "GDM 51.1.1", True, ""),
            ("usr/sbin/gdm3", "gdm3 51.1.1", True, ""),
            ("usr/bin/gdm3", "GDM 51.1.1", True, ""),
            ("usr/bin/gdm", "GDM 51.1.1", False, "tuna"),
            ("usr/bin/gdm", "GDM unknown", True, "tuna"),
            (None, None, False, "tuna"),
        )
        for binary_name, version, fallback_capability, expected_session in cases:
            with self.subTest(binary=binary_name, version=version, capability=fallback_capability), \
                    tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                if binary_name:
                    binary = root / binary_name
                    binary.parent.mkdir(parents=True)
                    # An external installed-binary fixture, not a caller-supplied
                    # version override: the real vendored helper runs --version
                    # and checks the compiled daemon/FallbackSession key.
                    capability = "# daemon/FallbackSession\n" if fallback_capability else ""
                    binary.write_text("#!/bin/sh\n" + capability
                                      + f'[ "$#" -eq 1 ] && [ "$1" = --version ] || exit 1\n'
                                      + f"printf '%s\\n' {shlex.quote(version)}\n")
                    binary.chmod(0o755)
                (root / "etc/gdm").mkdir(parents=True)
                (root / "etc/gdm/custom.conf").write_text("[daemon]\nDefaultSession=gnome.desktop\n")
                templates = root / "usr/share/accountsservice/user-templates"
                templates.mkdir(parents=True)
                for account_type in ("standard", "administrator"):
                    (templates / account_type).write_text(
                        "[User]\nLanguage=en_US.UTF-8\nSession=gnome\n\n[Extension]\nSession=keep\n")
                records = root / "var/lib/AccountsService/users"
                records.mkdir(parents=True)
                saved = b"[User]\nSession=gnome\nLanguage=fr_FR.UTF-8\n"
                (records / "existing").write_bytes(saved)
                sessions = root / "usr/share/wayland-sessions"
                sessions.mkdir(parents=True)
                (sessions / "tuna.desktop").write_text("[Desktop Entry]\nName=Tuna Desktop\nExec=tuna-session\n")
                (sessions / "gnome.desktop").write_text("[Desktop Entry]\nName=GNOME\nExec=gnome-session\n")
                environment = {**os.environ, "TUNAOS_GDM_DEFAULT_ROOT": str(root),
                               "TUNAOS_GDM_SESSIONS_ROOT": str(root)}
                for step in ("tuna-gdm-default-session.sh", "tuna-hide-other-sessions.sh"):
                    subprocess.run(["bash", str(source / step)], env=environment, check=True,
                                   capture_output=True, timeout=10)
                scope = lifecycle_scope(*GdmSessionList.NAMES, "gdm_daemon_key", "gdm_fallback_session",
                                        "GDM_LAUNCH_DIRS")
                which = lambda program: program if program in ("tuna-session", "gnome-session") else None
                offered = scope["gdm_sessions"](tuple(str(root) + d for d in scope["GDM_SESSION_DIRS"]), which=which)
                fallback = scope["gdm_fallback_session"](root / "etc/gdm/custom.conf",
                                                         tuple(str(root) + d for d in scope["GDM_LAUNCH_DIRS"]),
                                                         which=which)
                self.assertTrue(lane.greeter_list_ok({"sessions": offered})[0], offered)
                self.assertTrue(lane.fallback_session_ok({"fallback_session": fallback})[0], fallback)
                self.assertIn("NoDisplay=true", (sessions / "gnome.desktop").read_text())
                self.assertNotIn("NoDisplay", (sessions / "tuna.desktop").read_text())
                for account_type in ("standard", "administrator"):
                    self.assertEqual((root / "etc/accountsservice/user-templates" / account_type).read_text(),
                                     "[User]\nLanguage=en_US.UTF-8\n"
                                     f"Session={expected_session}\n\n[Extension]\nSession=keep\n")
                self.assertEqual({path.name: path.read_bytes() for path in records.iterdir()}, {"existing": saved})
                self.assertNotIn("DefaultSession", (root / "etc/gdm/custom.conf").read_text())
        # Real helper execution and configuration-file policy only, not a
        # booted GDM/AccountsService persistence proof.

    def test_orca_secret_generator_serves_only_the_fixture_user_once_per_login(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-orca-token"
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            stubs = root / "bin"
            stubs.mkdir()
            runtime = root / "run/user/1000"
            runtime.mkdir(parents=True)
            def run(user):
                (stubs / "id").write_text(f"#!/bin/sh\n[ \"$1\" = -un ] && echo {user} || echo 1000\n")
                (stubs / "id").chmod(0o755)
                script = source.read_text().replace("/run/user/", str(root / "run/user") + "/")
                return subprocess.run(["bash", "-c", script], env={**os.environ,
                    "PATH": str(stubs) + os.pathsep + os.environ["PATH"]},
                    capture_output=True, text=True, timeout=10, check=True).stdout
            for other in ("nobody", "tuna-tester"):
                self.assertEqual(run(other), "")
                self.assertFalse((runtime / "tuna-vm-orca-token").exists())
            for greeter in ("gdm", "gdm-greeter"):
                self.assertRegex(run(greeter), r"^ORCA_TEST_RPC_SECRET=[0-9a-f]{64}\n$")
                (runtime / "tuna-vm-orca-token").unlink()
            first = run("tuna-test")
            self.assertRegex(first, r"^ORCA_TEST_RPC_SECRET=[0-9a-f]{64}\n$")
            self.assertEqual(run("tuna-test"), first)
            self.assertEqual("ORCA_TEST_RPC_SECRET=" + (runtime / "tuna-vm-orca-token").read_text() + "\n", first)
            self.assertEqual((runtime / "tuna-vm-orca-token").stat().st_mode & 0o777, 0o600)


        # Fixture setup policy only, not a genuine reader proof.


class PublishedFixturePackages(unittest.TestCase):
    """Run 41230683948: `pacman -Sy` before the fixture install pulled
    core/python 3.14.9-1 over the shipped 3.14.8-1. The fixture resolves
    against the image's own sync databases instead."""
    LANE = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane"

    def run_helper(self, *args):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            # The helper's /etc paths are rewritten to these files below.
            (root / "pacman.conf").write_text(
                "[options]\nDBPath = /usr/lib/sysimage/lib/pacman/\n"
                f"[core]\nInclude = {root}/mirrorlist\n"
                f"[extra]\nInclude = {root}/mirrorlist\n"
                "[tunaos]\nServer = https://repo.tunaos.org/pacman/arch/$arch\n")
            (root / "mirrorlist").write_text("Server = https://fastly.mirror.pkgbuild.com/$repo/os/$arch\n")
            stubs = root / "bin"
            stubs.mkdir()
            (stubs / "pacman").write_text(
                "#!/bin/bash\nprintf '%s\\n' \"$@\" > \"$CALL/args\"\n"
                "cp \"$2\" \"$CALL/conf\"\n"
                "cp \"$(sed -n 's/^Include = //p' \"$2\" | head -1)\" \"$CALL/mirrorlist\"\n")
            (stubs / "pacman").chmod(0o755)
            script = ((self.LANE / "tuna-vm-published-pacman").read_text()
                      .replace("/etc/pacman.conf", str(root / "pacman.conf"))
                      .replace("/etc/pacman.d/mirrorlist", str(root / "mirrorlist")))
            result = subprocess.run(["bash", "-c", script, "tuna-vm-published-pacman", *args],
                env={**os.environ, "CALL": str(root), "PATH": str(stubs) + os.pathsep + os.environ["PATH"]},
                capture_output=True, text=True, timeout=10)
            called = (root / "args").exists()
            return (result, (root / "args").read_text().splitlines() if called else None,
                    (root / "conf").read_text() if called else None,
                    (root / "mirrorlist").read_text() if called else None)

    def test_install_uses_shipped_databases_with_archive_backing(self):
        result, args, conf, mirrors = self.run_helper("qemu-guest-agent", "python")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(args[2:], ["-S", "--needed", "--noconfirm", "qemu-guest-agent", "python"])
        self.assertEqual(args[0], "--config")
        self.assertIn("DBPath = /usr/lib/sysimage/lib/pacman/", conf)
        self.assertEqual(conf.count("Include = "), 2)
        self.assertEqual(mirrors.splitlines(), [
            "Server = https://fastly.mirror.pkgbuild.com/$repo/os/$arch",
            "Server = https://archive.archlinux.org/packages/.all"])

    def test_pacman_options_are_refused(self):
        for option in ("-y", "-Syu", "--refresh"):
            with self.subTest(option=option):
                result, args, _, _ = self.run_helper("python", option)
                self.assertEqual(result.returncode, 2)
                self.assertIsNone(args)

    def test_containerfile_never_resyncs_before_the_version_gate(self):
        containerfile = (self.LANE / "Containerfile.published").read_text()
        self.assertNotRegex(containerfile, r"pacman\s+-S\w*y")
        self.assertEqual(containerfile.count("tuna-vm-published-pacman gcc"), 1)
        install = containerfile.index("/run/tuna-vm-published-pacman qemu-guest-agent")
        self.assertLess(containerfile.index("pacman -Q > /usr/share/tuna-vm/shipped-packages.txt"), install)
        self.assertLess(install, containerfile.index('"fixture installation changed shipped package versions"'))


class TunaLoginScreen(unittest.TestCase):
    """#1164: the current build's login screen is `tuna-compositor --greeter`
    (tuna-greeter.service) supervising tuna-greeter, with no gnome-shell for
    GDM's greeter user (V-GREETER-TUNA). The guest probe finds the processes;
    the lane judges them."""
    LANE = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane"
    GDM_51_DROP_IN = b"[Unit]\nRequires=gnome-session-basic-services.target\nRequires=org.gnome.Shell@gdm.service"
    UNIT = "0::/user.slice/user-{uid}.slice/user@{uid}.service/session.slice/{unit}\n"

    def probe(self, processes, forked=(), lasts=0):
        """Run the lifecycle's greeter_processes on a scratch /proc. The
        `forked` ones are listed for the first `lasts` seconds only."""
        now = [0.0]
        clock = SimpleNamespace(monotonic=lambda: now[0], sleep=lambda s: now.__setitem__(0, now[0] + s))
        lasting, processes = processes, [*processes, *forked]
        uid = os.getuid()
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            for pid, comm, argv, ppid, unit in processes:
                entry = proc / str(pid)
                entry.mkdir()
                (entry / "cmdline").write_bytes(b"".join(arg.encode() + b"\0" for arg in argv))
                (entry / "stat").write_text(f"{pid} ({comm}) S {ppid} " + " ".join(["0"] * 20))
                (entry / "cgroup").write_text(self.UNIT.format(uid=uid, unit=unit))

            def fake_call(*args, check=True):
                if args[:2] != ("pgrep", "-u") or args[3] != "-x" or args[2] != str(uid):
                    raise AssertionError(f"unexpected probe: {args}")
                listed = processes if now[0] < lasts else lasting
                return "".join(f"{pid}\n" for pid, comm, *_ in listed if comm == args[4])
            import pathlib as real_pathlib
            fake_pathlib = SimpleNamespace(Path=lambda path: proc / str(path).removeprefix("/proc/")
                                           if str(path).startswith("/proc/") else real_pathlib.Path(path))
            scope = lifecycle_scope("greeter_process", "greeter_processes", "COMPOSITOR_COMM", "COMPOSITOR",
                                    "GREETER", PREFIX="tuna", call=fake_call, time=clock)
            scope["pathlib"] = fake_pathlib
            found = scope["greeter_processes"]([str(uid)])
        session = {"Id": "c1", "User": str(uid), "Class": "greeter",
                   "Service": "gdm-launch-environment", "Active": "yes", "VTNr": "1"}
        return {"manager": "gdm", "manager_active": True, "probe_uid": 0, "compositor_pids": [],
                "greeter_sessions": [session], **found}

    TUNA = [(901, "tuna-compositor", ["/usr/bin/tuna-compositor", "--greeter"], 880, "tuna-greeter.service"),
            (912, "tuna-greeter", ["/usr/bin/tuna-greeter"], 901, "tuna-greeter.service")]

    def test_tuna_login_screen_passes_and_is_the_accessibility_principal(self):
        greeter = self.probe(self.TUNA)
        self.assertEqual(greeter["greeter_kind"], "tuna-greeter")
        self.assertEqual(greeter["greeter_comm"], "tuna-greeter")
        self.assertEqual(greeter["greeter_pids"], ["912"])
        self.assertEqual(greeter["greeter_shells"], [])
        ok, detail = lane.greeter_tuna_ok(greeter)
        self.assertTrue(ok, detail)
        self.assertIn("tuna-compositor --greeter (pid 901)", detail)
        self.assertTrue(lane.tuna_greeter_ready(greeter))

    def test_the_shown_page_is_read_from_the_running_login_screens_trace(self):
        asked = []

        def page(journal, kind="tuna-greeter", pids=("912",)):
            def fake_call(*args, check=True):
                asked.append(args)
                return journal
            scope = lifecycle_scope("greeter_page", "GREETER", PREFIX="tuna", call=fake_call)
            return scope["greeter_page"]({"greeter_kind": kind, "greeter_pids": list(pids)})
        self.assertIsNone(page("tuna-greeter: greeter registered\ntuna-greeter: greeter users names=tuna"))
        self.assertIn("_PID=912", asked[-1])
        self.assertIn("--boot", asked[-1])
        self.assertEqual(page("tuna-greeter: greeter page users\n"
                              "tuna-greeter: greeter page prompt user=tuna"), "prompt")
        asked.clear()
        self.assertIsNone(page("tuna-greeter: greeter page users", kind="gnome-shell"))
        self.assertIsNone(page("tuna-greeter: greeter page users", pids=()))
        self.assertEqual(asked, [])

    def test_a_compositors_child_before_its_exec_is_not_a_second_compositor(self):
        """Run 52944432753: "runs 2 tuna-compositor --greeter, not one"."""
        fork = [(930, "tuna-compositor", ["/usr/bin/tuna-compositor", "--greeter"], 901, "tuna-greeter.service")]
        ok, detail = lane.greeter_tuna_ok(self.probe(self.TUNA, fork, lasts=0.1))
        self.assertTrue(ok, detail)
        # One that stays is a second compositor.
        ok, detail = lane.greeter_tuna_ok(self.probe(self.TUNA, fork, lasts=60))
        self.assertFalse(ok)
        self.assertIn("runs 2 tuna-compositor", detail)

    def test_gnome_shell_greeter_is_ready_but_not_tuna(self):
        greeter = self.probe([(700, "gnome-shell", ["/usr/bin/gnome-shell", "--mode=gdm"], 650,
                               "org.gnome.Shell@gdm.service")])
        self.assertEqual((greeter["greeter_kind"], greeter["greeter_pids"]), ("gnome-shell", ["700"]))
        self.assertTrue(lane.greeter_ready(greeter))
        self.assertFalse(lane.tuna_greeter_ready(greeter))
        ok, detail = lane.greeter_tuna_ok(greeter)
        self.assertFalse(ok)
        self.assertIn("gnome-shell runs for the greeter user", detail)

    def test_any_gnome_shell_beside_the_tuna_greeter_fails(self):
        greeter = self.probe(self.TUNA + [(700, "gnome-shell", ["/usr/bin/gnome-shell", "--mode=gdm"], 650,
                                           "org.gnome.Shell@gdm.service")])
        self.assertEqual(greeter["greeter_kind"], "tuna-greeter")
        self.assertFalse(lane.greeter_tuna_ok(greeter)[0])

    def test_compositor_must_be_the_greeter_unit_in_greeter_mode(self):
        cases = {
            "user-session compositor": [(901, "tuna-compositor", ["/usr/bin/tuna-compositor"], 880,
                                         "tuna-session.service"), self.TUNA[1]],
            "other unit": [self.TUNA[0][:4] + ("org.gnome.Shell@gdm.service",), self.TUNA[1]],
            "client not supervised": [self.TUNA[0], self.TUNA[1][:3] + (1, "tuna-greeter.service")],
            "two clients": self.TUNA + [(913, "tuna-greeter", ["/usr/bin/tuna-greeter"], 901,
                                         "tuna-greeter.service")],
            "two compositors": self.TUNA + [(902, "tuna-compositor", ["/usr/bin/tuna-compositor", "--greeter"],
                                             880, "tuna-greeter.service")],
            "no client yet": self.TUNA[:1],
        }
        for name, processes in cases.items():
            with self.subTest(name):
                self.assertFalse(lane.greeter_tuna_ok(self.probe(processes))[0])

    def test_tuna_gate_needs_one_active_greeter_session_and_the_new_probe(self):
        greeter = self.probe(self.TUNA)
        session = greeter["greeter_sessions"][0]
        for changes in ({"greeter_sessions": [session | {"Active": "no"}]},
                        {"greeter_sessions": [session, session | {"Id": "c2"}]},
                        {"greeter_sessions": [session | {"User": "0"}]}):
            with self.subTest(changes=changes):
                self.assertFalse(lane.greeter_tuna_ok(greeter | changes)[0])
        self.assertFalse(lane.greeter_tuna_ok({k: v for k, v in greeter.items() if k != "greeter_shells"})[0])

    def test_vendored_tunaos_step_replaces_gdm_51_drop_in_with_the_packaged_one(self):
        packaged = Path(__file__).resolve().parents[2] / "share/greeter/gnome-login.session.conf"
        drop_in = "usr/lib/systemd/user/gnome-session@gnome-login.target.d/gnome-login.session.conf"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / drop_in).parent.mkdir(parents=True)
            # GDM 51.1.1 data/gnome-login.session.conf, without a final newline.
            (root / drop_in).write_bytes(self.GDM_51_DROP_IN)
            (root / "usr/share/tuna-desktop/greeter").mkdir(parents=True)
            shutil.copyfile(packaged, root / "usr/share/tuna-desktop/greeter/gnome-login.session.conf")
            shutil.copyfile(packaged.parents[1] / "systemd/user/tuna-greeter.service",
                            root / "usr/lib/systemd/user/tuna-greeter.service")
            (root / "usr/bin").mkdir(parents=True)
            (root / "usr/bin/tuna-greeter").write_text("#!/bin/sh\n")
            (root / "usr/bin/tuna-greeter").chmod(0o755)
            run = lambda: subprocess.run(["bash", str(self.LANE / "tunaos/tuna-greeter.sh")],
                                         env={**os.environ, "TUNAOS_TUNA_GREETER_ROOT": str(root)},
                                         capture_output=True, text=True, timeout=10)
            result = run()
            self.assertEqual(result.returncode, 0, result.stderr)
            override = root / "etc/systemd/user" / drop_in.split("user/", 1)[1]
            self.assertEqual(override.read_bytes(), packaged.read_bytes())
            self.assertEqual((root / drop_in).read_bytes(), self.GDM_51_DROP_IN)
            # A requirement GDM adds would be lost by the copy: the step stops.
            override.unlink()
            (root / drop_in).write_bytes(self.GDM_51_DROP_IN + b"\nRequires=gdm-new.target\n")
            self.assertNotEqual(run().returncode, 0)
            self.assertFalse(override.exists())
            # GDM 48 starts GNOME Shell through session.conf: nothing to replace.
            (root / drop_in).unlink()
            (root / drop_in).with_name("session.conf").write_text("[Unit]\nRequires=org.gnome.Shell.target\n")
            self.assertEqual(run().returncode, 0)
            self.assertFalse(override.exists())

    def test_current_build_image_switches_the_login_screen_and_hashes_it(self):
        containerfile = (self.LANE / "Containerfile").read_text()
        self.assertNotIn("tuna-gdm-theme", containerfile.split("FROM ${BASE_IMAGE}\n")[-1])
        for path in ("/usr/bin/tuna-greeter", "/usr/lib/systemd/user/tuna-greeter.service",
                     "/etc/systemd/user/gnome-session@gnome-login.target.d/gnome-login.session.conf",
                     "/usr/lib/systemd/user/gnome-session@gnome-login.target.d/gnome-login.session.conf"):
            self.assertLess(containerfile.index(path), containerfile.index("> /usr/share/tuna-vm/shipped-payload.sha256"))
        self.assertIn("COPY packaging/marlin/vm-lane/tuna-greeter-trace.conf "
                      "/usr/lib/systemd/user/tuna-greeter.service.d/90-tuna-vm-lane.conf", containerfile)
        self.assertIn("Environment=TUNA_GREETER_TRACE=1", (self.LANE / "tuna-greeter-trace.conf").read_text())
        published = (self.LANE / "Containerfile.published").read_text()
        # The published flavor hashes whichever login screen it ships.
        self.assertIn('if test -f "$greeter_drop_in"; then', published)
        self.assertIn('"$@" > /usr/share/tuna-vm/shipped-payload.sha256', published)


class PublishedGreeterExpectation(unittest.TestCase):
    """The published image says which login screen it ships (tunaos#6203):
    its fixture hashes /usr/bin/tuna-greeter only when the image enables it."""
    TUNA = {"payload_sha256": ["a" * 64 + "  /usr/bin/tuna-session", "b" * 64 + "  /usr/bin/tuna-greeter"]}
    GNOME = {"payload_sha256": ["a" * 64 + "  /usr/bin/tuna-session",
                                "c" * 64 + "  /usr/share/tunaos/gdm-theme/gnome-shell-dark.css"]}

    def expects(self, payload, published):
        with tempfile.TemporaryDirectory() as out:
            (Path(out) / "shipped-payload.json").write_text(json.dumps(payload))
            return lane.expects_tuna_greeter(out, published)

    def test_published_lane_expects_the_greeter_the_image_ships(self):
        self.assertTrue(self.expects(self.TUNA, True))
        self.assertFalse(self.expects(self.GNOME, True))

    def test_source_built_lane_always_expects_the_tuna_greeter(self):
        self.assertTrue(lane.expects_tuna_greeter("/nonexistent", False))

    def test_login_judges_the_published_tuna_greeter(self):
        for payload, judged in ((self.TUNA, True), (self.GNOME, False)):
            recorded = []
            agent = unittest.mock.Mock()
            agent.run.side_effect = lambda action, payload=payload: payload if action == "payload" else {}
            with self.subTest(judged=judged), tempfile.TemporaryDirectory() as out, \
                    patch.object(lane.guest_agent, "GuestAgent", return_value=agent), \
                    patch.object(lane, "greeter_ready", return_value=True), \
                    patch.object(lane, "read_ppm"), patch.object(lane, "greeter_colors", return_value=9), \
                    patch.object(lane, "difference", return_value=0), \
                    patch.object(lane, "greeter_list_ok", return_value=(True, "")), \
                    patch.object(lane, "fallback_session_ok", return_value=(True, "")), \
                    patch.object(lane, "greeter_tuna_ok", return_value=(True, "")), \
                    patch.object(lane, "await_login", return_value=(True, {})), \
                    patch.object(lane.time, "sleep"):
                lane.gdm_login(unittest.mock.Mock(), "qga", out, lambda gate, *_: recorded.append(gate),
                               tuna_greeter=None)
                self.assertEqual("V-GREETER-TUNA" in recorded, judged)

    def test_user_switch_follows_the_greeter_not_the_acquisition(self):
        source = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        body = next(node for node in ast.parse(source.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "run_lifecycle").body
        statement = next(node for node in body if "vm_lock_user_switch" in ast.unparse(node))
        for tuna_greeter in (True, False):
            ran = []
            scope = dict.fromkeys(("qmp", "agent", "evidence", "record", "password_unlock",
                                   "open_power_menu_row"))
            scope |= {"published": True, "tuna_greeter": tuna_greeter}
            with self.subTest(tuna_greeter=tuna_greeter), \
                    patch("vm_lock_user_switch.run", lambda *_, ran=ran: ran.append(True)):
                exec(compile(ast.Module(body=[statement], type_ignores=[]), str(source), "exec"), scope)
                self.assertEqual(bool(ran), tuna_greeter)

    def test_published_fixture_traces_the_login_screen_the_user_switch_reads(self):
        published = (Path(__file__).resolve().parents[2]
                     / "packaging/marlin/vm-lane/Containerfile.published").read_text()
        self.assertIn("COPY packaging/marlin/vm-lane/tuna-greeter-trace.conf "
                      "/usr/lib/systemd/user/tuna-greeter.service.d/90-tuna-vm-lane.conf", published)


class GdmGreeterReadiness(unittest.TestCase):
    def gdm(self, **changes):
        greeter = {"manager": "gdm", "manager_active": True, "probe_uid": 0, "greeter_pids": ["812"],
                   "greeter_uids": [60578], "compositor_pids": [],
                   "greeter_sessions": [{"Id": "c1", "User": "60578", "Class": "greeter",
                                         "Service": "gdm-launch-environment", "Active": "yes", "VTNr": "1"}]}
        return greeter | changes

    def test_active_non_root_gdm_greeter_is_ready(self):
        self.assertTrue(lane.greeter_ready(self.gdm()))

    def test_gdm_greeter_needs_its_active_session_and_no_survivor(self):
        session = self.gdm()["greeter_sessions"][0]
        for changes in ({"manager_active": False}, {"manager": "greetd"}, {"greeter_pids": []},
                        {"greeter_uids": [0]}, {"compositor_pids": ["901"]}, {"greeter_sessions": []},
                        {"greeter_sessions": [session | {"Active": "no"}]},
                        {"greeter_sessions": [session | {"Service": "gdm-password"}]},
                        {"greeter_sessions": [session | {"User": "0"}]}, {"probe_uid": 1000}):
            with self.subTest(changes=changes):
                self.assertFalse(lane.greeter_ready(self.gdm(**changes)))

    def test_gdm_session_stream_records_reassemble(self):
        text = ("[  42.1] /usr/lib/gdm-wayland-session[1203]: tuna-shell-gtk: lock password submitted\n"
                "[  42.2] /usr/lib/gdm-wayland-session[1203]: tuna-shell-gtk: lock command result applied=\n"
                "[  42.3] /usr/lib/gdm-wayland-session[1203]: false\n")
        self.assertEqual(lane.session_records(text), ["tuna-shell-gtk: lock password submitted",
                                                      "tuna-shell-gtk: lock command result applied=false"])

    def test_warning_coloured_gdm_stream_reads_as_plain_records(self):
        # Run 40969124480: journald colours GDM's warning-priority stderr
        # stream on the console; the colour must not glue records together.
        colour = "\x1b[0;1;33m\x1b[0;1;38:5:185m"
        serial = ("[ 465.7] /usr/lib/gdm-wayland-session[2059]: " + colour
                  + "tuna-shell-gtk: lock command result applied=false request_id=93\x1b[0m\n"
                  "[ 469.5] /usr/lib/gdm-wayland-session[1947]: " + colour
                  + 'tuna-compositor: lock authentication owned retirement {"pid":1947}\x1b[0m\n'
                  "[ 469.6] /usr/lib/gdm-wayland-session[2059]: " + colour + "false\x1b[0m\n")
        with tempfile.TemporaryDirectory() as root:
            path = Path(root, "serial.log")
            path.write_bytes(serial.encode())
            text = lane.read_text(str(path))
        self.assertNotIn("\x1b", text)
        self.assertEqual(lane.session_records(text), [
            "tuna-shell-gtk: lock command result applied=false request_id=93false",
            'tuna-compositor: lock authentication owned retirement {"pid":1947}'])


class DelayedAuthFailureDiagnostics(unittest.TestCase):
    """Pure fixtures and fake QGA responses; never invoke guest or host PAM."""
    SOURCE = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"

    def observer(self, rows):
        names = {"public_auth_identity", "classify_pam_helpers", "gdm_reauth_workers",
                 "delayed_auth_state", "delayed_auth_error"}
        nodes = [node for node in ast.parse(self.SOURCE.read_text()).body
                 if isinstance(node, ast.FunctionDef) and node.name in names]
        scope = {"OWNER": SimpleNamespace(pw_uid=1000), "COMPOSITOR": "tuna-compositor", "json": json,
                 "GDM_WORKER": "gdm-session-worker",
                 "pam_process_snapshot": lambda: rows,
                 "pathlib": SimpleNamespace(Path=lambda _: SimpleNamespace(
                     stat=lambda: SimpleNamespace(st_dev=1, st_ino=78))),
                 "STATE": SimpleNamespace(read_text=lambda: json.dumps({"auth_owner": {"outer_pending": True}}))}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(self.SOURCE), "exec"), scope)
        return scope

    def rows(self):
        desktop = dict(pid=600, uid=1000, ppid=2, pgrp=2, start_ticks=1500,
                       executable="tuna-compositor", exe_device=1, exe_inode=77,
                       _marked=False, _private=False, _state="S")
        child = dict(desktop, pid=700, ppid=600, pgrp=700, start_ticks=1700)
        return desktop, child

    def diagnostic(self):
        return {"stage": "desktop-identity", "exception_type": "RuntimeError",
                "code": "desktop-not-unique", "root_count": 2, "expected_desktop_present": True}

    def test_real_observer_pre_exec_ambiguity_remains_fatal_with_typed_comparison(self):
        desktop, child = self.rows()
        for group in (2, 700):
            scope = self.observer([desktop, dict(child, pgrp=group)])
            with self.assertRaisesRegex(RuntimeError, "original desktop identity missing or replaced") as caught:
                scope["delayed_auth_state"](600, 1500)
            self.assertEqual(scope["delayed_auth_error"](caught.exception), self.diagnostic())

    def test_missing_or_replaced_desktop_is_still_fatal_and_distinguishable(self):
        desktop, _ = self.rows()
        for rows, expected in [([], {**self.diagnostic(), "root_count": 0, "expected_desktop_present": False}),
                               ([dict(desktop, start_ticks=1501)],
                                {"stage": "desktop-identity", "exception_type": "RuntimeError",
                                 "code": "desktop-identity-mismatch"})]:
            scope = self.observer(rows)
            with self.assertRaises(RuntimeError) as caught:
                scope["delayed_auth_state"](600, 1500)
            self.assertEqual(scope["delayed_auth_error"](caught.exception), expected)

    def test_observer_success_predicate_does_not_change(self):
        desktop, child = self.rows()
        helper = dict(child, _marked=True, _private=True)
        delay = dict(child, pid=701, ppid=700, pgrp=701, start_ticks=1800,
                     executable="sleep", exe_inode=78)
        for rows, ready in [([desktop], False), ([desktop, helper], False),
                            ([desktop, helper, delay], True),
                            ([desktop, dict(helper, uid=1001), delay], False),
                            ([desktop, helper, dict(delay, ppid=999)], False)]:
            self.assertIs(self.observer(rows)["delayed_auth_state"](600, 1500)["real_pam_delay_running"], ready)

    def test_unexpected_exception_text_and_attributes_are_never_copied(self):
        scope = self.observer([])
        error = RuntimeError("private exception text")
        error.delayed_auth_stage = "private stage"
        error.delayed_auth_code = "private code"
        self.assertEqual(scope["delayed_auth_error"](error),
                         {"stage": "arguments", "exception_type": "RuntimeError", "code": "observation-exception"})
        class PrivateException(Exception):
            pass
        self.assertEqual(scope["delayed_auth_error"](PrivateException("private text"))["exception_type"], "OtherError")

    def test_actual_process_reader_failures_have_distinct_fixed_codes(self):
        # Reads that never settle (metadata always partial, group changing
        # between every pair of reads) still fail with their fixed code once
        # the bounded re-reads are spent; one-shot transitions are covered by
        # InventoryProcessRaces.
        node = next(node for node in ast.parse(self.SOURCE.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "auth_process")
        for metadata, changed_group, code in [(b"", False, "process-metadata-invalid"),
                (b"/usr/bin/tuna-compositor\0", True, "process-identity-changed")]:
            reads, sleeps = [0], []
            class ProcPart:
                def __init__(self, kind="process"):
                    self.kind = kind
                def __truediv__(self, kind):
                    return ProcPart(kind)
                def stat(self):
                    return SimpleNamespace(st_uid=1000, st_dev=1, st_ino=77)
                def read_text(self):
                    reads[0] += 1
                    group = 700 if changed_group and reads[0] % 2 == 0 else 2
                    return "700 (controlled) " + " ".join(["S", "600", str(group)] + ["0"] * 16 + ["1700"])
                def open(self, mode):
                    return io.BytesIO(metadata)
            scope = self.observer([])
            scope["pathlib"] = SimpleNamespace(Path=lambda path:
                ProcPart() if str(path).startswith("/proc/") else Path(path))
            scope["os"] = SimpleNamespace(readlink=lambda _: "/usr/bin/tuna-compositor")
            scope["time"] = SimpleNamespace(sleep=sleeps.append)
            scope["PAM_HELPER_FLAG"] = b"--internal-pam-conversation"
            exec(compile(ast.Module(body=[node], type_ignores=[]), str(self.SOURCE), "exec"), scope)
            scope["pam_process_snapshot"] = lambda: [scope["auth_process"](700)]
            with self.assertRaises(RuntimeError) as caught:
                scope["delayed_auth_state"](600, 1500)
            self.assertEqual(scope["delayed_auth_error"](caught.exception),
                             {"stage": "process-snapshot", "exception_type": "RuntimeError", "code": code})
            self.assertEqual(len(sleeps), 19)
            self.assertEqual(reads[0], 20 if metadata == b"" else 40)

    def test_other_read_errors_keep_only_their_fixed_stage_and_type(self):
        desktop, _ = self.rows()
        for stage, kind in [("process-snapshot", "PermissionError"),
                            ("sleep-identity", "FileNotFoundError"),
                            ("owner-read", "FileNotFoundError"),
                            ("owner-parse", "JSONDecodeError")]:
            scope = self.observer([desktop])
            def fail(error):
                raise error
            if stage == "process-snapshot":
                scope["pam_process_snapshot"] = lambda: fail(PermissionError("private metadata"))
            elif stage == "sleep-identity":
                scope["pathlib"] = SimpleNamespace(Path=lambda _: SimpleNamespace(
                    stat=lambda: fail(FileNotFoundError("private path"))))
            else:
                scope["STATE"] = SimpleNamespace(read_text=(lambda: "{private") if stage == "owner-parse"
                    else lambda: fail(FileNotFoundError("private path")))
            with self.assertRaises(Exception) as caught:
                scope["delayed_auth_state"](600, 1500)
            record = scope["delayed_auth_error"](caught.exception)
            self.assertEqual(record, {"stage": stage, "exception_type": kind, "code": "observation-exception"})
            self.assertIn('"stage": "' + stage + '"', self.transport_error({"delayed_auth_error": record}))

    def test_actual_action_emits_bounded_record_then_exits_nonzero(self):
        import contextlib
        tree = ast.parse(self.SOURCE.read_text())
        main = next(node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name == "main")
        branch = next(node for node in ast.walk(main) if isinstance(node, ast.If)
                      and isinstance(node.test, ast.Compare)
                      and any(isinstance(value, ast.Constant) and value.value == "delayed-auth-state"
                              for value in node.test.comparators))
        scope = self.observer([])
        scope["sys"] = SimpleNamespace(argv=["probe", "delayed-auth-state", "600", "1500"])
        output = io.StringIO()
        with contextlib.redirect_stdout(output), self.assertRaises(SystemExit) as caught:
            exec(compile(ast.Module(body=branch.body, type_ignores=[]), str(self.SOURCE), "exec"), scope)
        self.assertEqual(caught.exception.code, 1)
        self.assertEqual(json.loads(output.getvalue()), {"delayed_auth_error": {
            **self.diagnostic(), "root_count": 0, "expected_desktop_present": False}})

    def transport_error(self, payload, **status):
        import contextlib
        actor = lane.guest_agent.GuestAgent.__new__(lane.guest_agent.GuestAgent)
        actor._caller_deadline = None
        output = base64.b64encode(json.dumps(payload).encode()).decode()
        failure = {"exited": True, "exitcode": 1, "out-data": output,
                   "err-data": base64.b64encode(b"private arbitrary traceback").decode(), **status}
        output_log = io.StringIO()
        with contextlib.redirect_stdout(output_log), patch.object(actor, "command", side_effect=[{"pid": 10}, failure]):
            with self.assertRaises(RuntimeError) as caught:
                actor.run("delayed-auth-state", 600, 1500)
        message = str(caught.exception)
        self.last_transport_log = output_log.getvalue()
        self.assertNotIn("private", message)
        self.assertNotIn("private", self.last_transport_log)
        self.assertIn("failed (exit=1)", message)
        if message == "guest lifecycle delayed-auth-state failed (exit=1)":
            self.assertEqual(self.last_transport_log, "")
        return message

    def test_transport_keeps_failure_and_includes_only_valid_record(self):
        message = self.transport_error({"delayed_auth_error": self.diagnostic()})
        self.assertIn('"code": "desktop-not-unique"', message)
        self.assertIn('"expected_desktop_present": true', message)
        prefix = "tuna-vm-lane: delayed-auth-state failure "
        self.assertTrue(self.last_transport_log.startswith(prefix))
        self.assertEqual(json.loads(self.last_transport_log[len(prefix):]), self.diagnostic())

    def test_transport_rejects_unknown_malformed_unbounded_or_truncated_records(self):
        record = self.diagnostic()
        invalid = [None, [], {}, {**record, "extra": "private"},
                   {**record, "exception_type": "private"}, {**record, "stage": "private"},
                   {**record, "code": "private"}, {**record, "root_count": True},
                   {**record, "root_count": -1}, {**record, "root_count": 1},
                   {**record, "root_count": 0}, {**record, "root_count": 65536},
                   {**record, "expected_desktop_present": 1},
                   {**record, "stage": "owner-read"},
                   {**record, "code": "observation-exception"},
                   {**record, "exception_type": "OtherError"}]
        generic = "guest lifecycle delayed-auth-state failed (exit=1)"
        for value in invalid:
            self.assertEqual(self.transport_error({"delayed_auth_error": value}), generic)
        self.assertEqual(self.transport_error({"delayed_auth_error": record, "extra": "private"}), generic)
        for encoded in ["!", "A" * 5465, base64.b64encode(b"x" * 4097).decode(),
                        base64.b64encode(b"[]").decode(), base64.b64encode(b"\xff").decode(), None]:
            self.assertEqual(self.transport_error({}, **{"out-data": encoded}), generic)
        self.assertEqual(self.transport_error({"delayed_auth_error": record}, **{"out-truncated": True}), generic)


class InventoryProcessRaces(unittest.TestCase):
    """Production inventory()/auth_process() over controlled /proc fixtures.

    Runs 40822030597, 40811118152 and 40173107742 started an inventory poll
    ~60 ms before `lock password submitted`; it exited 1 before the PAM helper
    retired, while the helper (and pam_unix's unix_chkpwd child) was being
    spawned. Fixtures only; never a guest, PAM or real /proc."""
    NAMES = ("auth_process", "public_auth_identity", "classify_pam_helpers", "pam_process_snapshot",
             "inventory", "inventory_error", "owner_login_session", "INVENTORY_STAGES")
    STATE = {"locked": True, "windows": [], "focused": None, "active_workspace": 0}
    DESKTOP_ARGS = b"/usr/bin/tuna-compositor\0"
    HELPER_ARGS = b"/proc/self/fd/11\0--internal-pam-conversation\0"

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "bin").mkdir()
        self.binaries = {}
        for name in ("tuna-compositor", "tuna-shell-gtk"):
            self.binaries[name] = self.root / "bin" / name
            self.binaries[name].write_bytes(name.encode())
        self.process(600, 2, 2, 1500, "tuna-compositor", self.DESKTOP_ARGS)
        self.process(650, 600, 650, 1600, "tuna-shell-gtk")
        self.process(700, 600, 700, 1700, "tuna-compositor", self.HELPER_ARGS)
        self.readlinks, self.sleeps = {}, []
        self.on_readlink = lambda pid, count: None
        self.on_sleep = lambda: None

    def process(self, pid, parent, group, ticks, binary, args=None):
        path = self.root / "proc" / str(pid)
        path.mkdir(parents=True)
        fields = ["S", str(parent), str(group)] + ["0"] * 16 + [str(ticks)]
        (path / "stat").write_text(f"{pid} ({binary[:15]}) " + " ".join(fields))
        if args is not None:
            (path / "cmdline").write_bytes(args)
        (path / "exe").symlink_to(self.binaries[binary])

    def guest(self, state=None, call=None):
        uid = os.getuid()
        class SnapshotProcPath:
            """os.PathLike proxy with snapshot, pid-sorted /proc iteration.

            Readdir order and mid-scan birth visibility differ across
            filesystems, but race hooks address (pid, readlink-count) pairs
            that only model the designed interleaving under one order.
            Materialize each fake-/proc-root iterator at creation, numeric
            pids ascending, so every environment replays the same scan.
            """
            def __init__(self, real, root=False):
                self._real = real
                self._root = root
            def __getattr__(self, name):
                return getattr(self._real, name)
            def __fspath__(self):
                return os.fspath(self._real)
            def __str__(self):
                return str(self._real)
            def __eq__(self, other):
                mine = self._real
                theirs = other._real if isinstance(other, SnapshotProcPath) else other
                return mine == theirs
            def __hash__(self):
                return hash(self._real)
            def __truediv__(self, other):
                return SnapshotProcPath(self._real / other)
            def iterdir(self):
                entries = list(self._real.iterdir())
                if not self._root:
                    return (SnapshotProcPath(e) for e in entries)
                entries.sort(key=lambda e: (not e.name.isdigit(),
                                            int(e.name) if e.name.isdigit() else e.name))
                return (SnapshotProcPath(e) for e in entries)
        def proc_path(path):
            path = str(path)
            if path == "/proc":
                return SnapshotProcPath(self.root / "proc", root=True)
            if path.startswith("/proc/"):
                return SnapshotProcPath(self.root / "proc" / path[len("/proc/"):])
            return SnapshotProcPath(Path(path))
        def readlink(path):
            target = os.readlink(path)
            pid = int(Path(path).parent.name)
            self.readlinks[pid] = self.readlinks.get(pid, 0) + 1
            self.on_readlink(pid, self.readlinks[pid])
            return target
        def sleep(seconds):
            self.sleeps.append(seconds)
            self.on_sleep()
        def sessions(*args, check=True):
            if args[:2] == ("loginctl", "list-sessions"):
                return f"1 {uid} tuna-test seat0 tty1"
            if args[:2] == ("loginctl", "show-session"):
                return f"Id=1\nVTNr=2\nUser={uid}\nService=gdm-password\nType=wayland\nClass=user"
            raise AssertionError(args)
        state_path = self.root / "tuna-vm-state.json"
        state_path.write_text(json.dumps(self.STATE) if state is None else state)
        scope = lifecycle_scope(*self.NAMES)
        scope.update(json=json, traceback=__import__("traceback"), STATE=state_path,
                     os=SimpleNamespace(readlink=readlink, geteuid=lambda: 0),
                     pathlib=SimpleNamespace(Path=proc_path), time=SimpleNamespace(sleep=sleep),
                     OWNER=SimpleNamespace(pw_uid=uid, pw_name="tuna-test"),
                     LOGIN_SERVICE="gdm-password", call=call or sessions,
                     PAM_HELPER_FLAG=b"--internal-pam-conversation", **guest_identity())
        return scope

    def pids(self, result):
        return [(p["pid"], p["executable"]) for p in result["processes"]]

    def test_classified_helper_is_excluded_from_owned_processes(self):
        result = self.guest()["inventory"]()
        self.assertEqual(self.pids(result), [(600, "tuna-compositor"), (650, "tuna-shell-gtk")])
        self.assertEqual(self.sleeps, [])

    def late_compositor(self, parent=600, group=701, ticks=1800, args=None, other_inode=False):
        # The first /proc iterator has already captured its entries when 700
        # is read. The second iterator sees 701, just like a new wake-time PAM
        # conversation between the helper snapshot and owned-process scan.
        def spawned(pid, count):
            if pid == 700 and count == 2:
                self.process(701, parent, group, ticks, "tuna-compositor",
                             self.HELPER_ARGS if args is None else args)
                if other_inode:
                    other = self.root / "other/tuna-compositor"
                    other.parent.mkdir()
                    other.write_bytes(self.binaries["tuna-compositor"].read_bytes())
                    executable = self.root / "proc/701/exe"
                    executable.unlink()
                    executable.symlink_to(other)
        self.on_readlink = spawned
        return self.guest()

    def test_helper_born_between_snapshots_is_classified_at_its_scan(self):
        scope = self.late_compositor()
        windows = [{"id": 4, "app_id": "org.tuna.VmInput", "rect": [440, 296, 400, 240],
                    "workspace": 0}]
        scope["STATE"].write_text(json.dumps({**self.STATE, "windows": windows}))
        result = scope["inventory"]()
        self.assertEqual(self.pids(result), [(600, "tuna-compositor"), (650, "tuna-shell-gtk")])
        self.assertEqual([(p["pid"], p["start_ticks"]) for p in result["processes"]],
                         [(600, 1500), (650, 1600)])
        self.assertEqual(result["state"]["windows"], windows)
        self.assertTrue(result["state"]["locked"])
        self.assertGreaterEqual(self.readlinks[701], 2)  # read its actual metadata
        self.assertEqual(self.sleeps, [])

    def test_late_unrelated_or_impostor_compositors_remain_owned_process_mismatches(self):
        for options in ({"parent": 999}, {"group": 600}, {"ticks": 1400},
                        {"args": self.DESKTOP_ARGS},
                        {"args": self.HELPER_ARGS[:-1] + b"\0extra\0"},
                        {"other_inode": True}):
            with self.subTest(options=options):
                self.setUp()
                result = self.late_compositor(**options)["inventory"]()
                self.assertEqual(self.pids(result), [(600, "tuna-compositor"),
                                 (650, "tuna-shell-gtk"), (701, "tuna-compositor")])

    def test_late_helper_cannot_bind_to_reused_desktop_parent_pid(self):
        scope = self.late_compositor()
        spawned = self.on_readlink
        def reused(pid, count):
            spawned(pid, count)
            if pid == 701 and count == 2:
                stat = self.root / "proc/600/stat"
                stat.write_text(stat.read_text().replace("1500", "1750"))
        self.on_readlink = reused
        result = scope["inventory"]()
        self.assertEqual(self.pids(result), [(600, "tuna-compositor"),
                         (650, "tuna-shell-gtk"), (701, "tuna-compositor")])

    def test_ambiguous_original_desktop_never_excludes_private_children(self):
        self.process(701, 2, 2, 1800, "tuna-compositor", self.DESKTOP_ARGS)
        result = self.guest()["inventory"]()
        self.assertEqual(self.pids(result), [(600, "tuna-compositor"), (650, "tuna-shell-gtk"),
                         (700, "tuna-compositor"), (701, "tuna-compositor")])

    def test_classified_helper_pid_reuse_is_not_excluded_by_numeric_pid(self):
        def reused(pid, count):
            if pid == 700 and count == 3:
                (self.root / "proc/700/cmdline").write_bytes(self.DESKTOP_ARGS)
                stat = self.root / "proc/700/stat"
                stat.write_text(stat.read_text().replace("1700", "1800"))
        self.on_readlink = reused
        result = self.guest()["inventory"]()
        self.assertEqual(self.pids(result), [(600, "tuna-compositor"),
                         (650, "tuna-shell-gtk"), (700, "tuna-compositor")])

    def test_helper_exiting_after_its_scan_read_is_absent_not_an_owned_compositor(self):
        # Snapshot readlinks 700 twice; the scan's own read is the third.
        def exit_after_scan_read(pid, count):
            if pid == 700 and count == 3:
                (self.root / "proc/700/exe").unlink()  # exited; a zombie keeps stat
        self.on_readlink = exit_after_scan_read
        result = self.guest()["inventory"]()
        self.assertEqual(self.pids(result), [(600, "tuna-compositor"), (650, "tuna-shell-gtk")])
        import shutil
        self.setUp()
        self.on_readlink = lambda pid, count: (pid == 700 and count == 3
                                               and shutil.rmtree(self.root / "proc/700"))
        result = self.guest()["inventory"]()
        self.assertEqual(self.pids(result), [(600, "tuna-compositor"), (650, "tuna-shell-gtk")])

    def test_helper_exiting_mid_snapshot_read_is_absent_not_a_failure(self):
        # exit_mm() releases the command line before the exe link and stat go.
        def released(pid, count):
            if pid == 700 and count == 2:
                (self.root / "proc/700/cmdline").write_bytes(b"")
        self.on_readlink = released
        self.on_sleep = lambda: (self.root / "proc/700/exe").unlink()
        result = self.guest()["inventory"]()
        self.assertEqual(self.pids(result), [(600, "tuna-compositor"), (650, "tuna-shell-gtk")])
        self.assertEqual(self.sleeps, [0.005])

    def scripted(self, timeline):
        """auth_process over one /proc/701 whose state follows `timeline`:
        (reads, state) pairs served in order, the last persisting; a None
        state is a reaped process."""
        reads = [0]
        def current():
            reads[0] += 1
            index = reads[0]
            for count, value in timeline:
                if count is None or index <= count:
                    if value is None:
                        raise FileNotFoundError("reaped")
                    return value
                index -= count
        class Part:
            def __init__(self, part=None):
                self.part = part
            def __truediv__(self, part):
                return Part(part)
            def read_text(self):
                value = current()
                return "701 (x) " + " ".join(["S", "600", str(value["pgrp"])] + ["0"] * 16 + ["1700"])
            def stat(self):
                value = current()
                if self.part is None:
                    return SimpleNamespace(st_uid=value["uid"])
                return SimpleNamespace(st_dev=1, st_ino=value["inode"])
            def open(self, mode):
                return io.BytesIO(current()["cmdline"])
        scope = self.guest()
        scope["pathlib"] = SimpleNamespace(Path=lambda path: Part() if str(path).startswith("/proc/") else Path(path))
        scope["os"] = SimpleNamespace(readlink=lambda path: current()["exe"])
        scope["OWNER"] = SimpleNamespace(pw_uid=1000)
        return scope["auth_process"](701), scope

    def test_spawn_transitions_settle_to_one_consistent_identity(self):
        forked = dict(uid=1000, exe="/usr/bin/tuna-compositor", inode=77, pgrp=2, cmdline=self.DESKTOP_ARGS)
        grouped = dict(forked, pgrp=701)
        helper = dict(grouped, cmdline=self.HELPER_ARGS)
        # Rust's pre_exec setpgid(0, 0) lands between the two stat reads.
        row, _ = self.scripted([(5, forked), (None, grouped)])
        self.assertEqual((row["pgrp"], row["_marked"]), (701, False))
        self.assertEqual(self.sleeps, [0.005])
        # execve(): the command line reads empty until the new image's is set.
        self.sleeps.clear()
        row, _ = self.scripted([(4, grouped), (1, dict(grouped, cmdline=b"")), (None, helper)])
        self.assertEqual((row["pgrp"], row["_private"]), (701, True))
        self.assertEqual(self.sleeps, [0.005])
        # pam_unix's fork of the helper executes setuid unix_chkpwd mid-read.
        self.sleeps.clear()
        child = dict(helper, pgrp=700)
        chkpwd = dict(child, uid=0, exe="/usr/bin/unix_chkpwd", inode=99)
        row, scope = self.scripted([(6, child), (None, chkpwd)])
        self.assertEqual((row["uid"], row["executable"], row["exe_inode"]), (0, "unix_chkpwd", 99))
        desktop = dict(pid=600, uid=1000, ppid=2, pgrp=2, start_ticks=1500, executable="tuna-compositor",
                       exe_device=1, exe_inode=77, _marked=False, _private=False, _state="S")
        self.assertEqual(scope["classify_pam_helpers"]([desktop, row]), (desktop, []))
        # Reaped mid-read: absent.
        row, _ = self.scripted([(4, helper), (None, None)])
        self.assertIsNone(row)

    def failure(self, scope, kind):
        """inventory()'s record with the traceback intact (assertRaises drops it)."""
        try:
            scope["inventory"]()
        except kind as error:
            return scope["inventory_error"](error)
        self.fail("inventory unexpectedly succeeded")

    def test_unsettled_helper_still_fails_with_staged_record_and_own_frames(self):
        (self.root / "proc/700/cmdline").write_bytes(self.HELPER_ARGS[:-1])  # never NUL-terminated
        record = self.failure(self.guest(), RuntimeError)
        self.assertEqual(len(self.sleeps), 19)
        self.assertEqual({key: record[key] for key in ("stage", "exception_type", "code")},
                         {"stage": "pam-snapshot", "exception_type": "RuntimeError",
                          "code": "process-metadata-invalid"})
        self.assertEqual([name for name, _ in record["frames"]],
                         ["inventory", "pam_process_snapshot", "auth_process"])
        lines = LIFECYCLE_SOURCE.read_text().splitlines()
        self.assertEqual(lines[record["frames"][-1][1] - 1].strip(), "raise error")
        self.assertTrue(lane.guest_agent.valid_inventory_error(record))

    def test_partially_written_state_file_fails_closed_at_parse_stage(self):
        # Readers reject malformed snapshots rather than retrying past them.
        # The publisher's real filesystem/concurrency tests cover atomic
        # visibility; this test exercises the runtime consumer's typed failure.
        record = self.failure(self.guest(state=json.dumps(self.STATE)[:17]), json.JSONDecodeError)
        self.assertEqual({key: record[key] for key in ("stage", "exception_type", "code")},
                         {"stage": "state-parse", "exception_type": "JSONDecodeError",
                          "code": "observation-exception"})
        self.assertEqual([name for name, _ in record["frames"]], ["inventory"])
        self.assertTrue(lane.guest_agent.valid_inventory_error(record))

    def run_branch(self, scope):
        import contextlib
        main = next(node for node in ast.parse(LIFECYCLE_SOURCE.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "main")
        branch = next(node for node in ast.walk(main) if isinstance(node, ast.If)
                      and isinstance(node.test, ast.Compare)
                      and any(isinstance(value, ast.Constant) and value.value == "inventory"
                              for value in node.test.comparators))
        output = io.StringIO()
        with contextlib.redirect_stdout(output), self.assertRaises(SystemExit) as caught:
            exec(compile(ast.Module(body=branch.body, type_ignores=[]), str(LIFECYCLE_SOURCE), "exec"), scope)
        self.assertEqual(caught.exception.code, 1)
        return output.getvalue()

    def transport(self, output, action="inventory", **status):
        import contextlib
        actor = lane.guest_agent.GuestAgent.__new__(lane.guest_agent.GuestAgent)
        actor._caller_deadline = None
        failure = {"exited": True, "exitcode": 1, "out-data": base64.b64encode(output.encode()).decode(),
                   "err-data": base64.b64encode(b"private traceback text").decode(), **status}
        log = io.StringIO()
        with contextlib.redirect_stdout(log), patch.object(actor, "command", side_effect=[{"pid": 10}, failure]):
            with self.assertRaises(RuntimeError) as caught:
                actor.run(action)
        self.assertNotIn("private", str(caught.exception) + log.getvalue())
        return str(caught.exception), log.getvalue()

    def test_failed_action_returns_bounded_record_the_host_logs_and_raises(self):
        def failing(*args, check=True):
            raise subprocess.CalledProcessError(1, list(args), output="private stdout", stderr="private stderr")
        output = self.run_branch(self.guest(call=failing))
        root = json.loads(output)
        self.assertEqual(set(root), {"inventory_error"})
        record = root["inventory_error"]
        self.assertEqual({key: record[key] for key in ("stage", "exception_type", "code", "returncode")},
                         {"stage": "login-session", "exception_type": "CalledProcessError",
                          "code": "observation-exception", "returncode": 1})
        # This fake call() is not probe code, so only probe frames remain; argv and output never leave.
        self.assertEqual([name for name, _ in record["frames"]], ["inventory", "owner_login_session"])
        for private in ("private", "loginctl", "list-sessions", "/proc"):
            self.assertNotIn(private, output)
        message, log = self.transport(output)
        self.assertEqual(message, "guest lifecycle inventory failed (exit=1): " + json.dumps(record))
        self.assertEqual(log, "tuna-vm-lane: inventory failure " + json.dumps(record) + "\n")

    STATE_READ_RECORD = {"stage": "state-read", "exception_type": "FileNotFoundError",
                         "code": "observation-exception", "errno": 2,
                         "frames": [["main", 2752], ["inventory", 458]]}

    def await_login(self, failures):
        """lane.await_login over a real GuestAgent whose first `failures`
        inventory polls fail at state-read (None: every poll). Returns
        ((started, login), host log, the guest's login-session reply)."""
        import contextlib
        actor = lane.guest_agent.GuestAgent.__new__(lane.guest_agent.GuestAgent)
        login = {"probe_uid": 0, "session_uid": 1000, "desktop": ["tuna-compositor"],
                 "session": {"Service": lane.LOGIN_SERVICE, "User": "1000"}}
        owner = {"probe_uid": 0, "session_uid": 1000, "session": login["session"],
                 "processes": [{"executable": "tuna-compositor"}]}
        actions = []

        def command(name, **arguments):
            if name == "guest-exec":
                actions.append(arguments["arg"][0])
                return {"pid": len(actions)}
            if actions[-1] == "login-session":
                exitcode, output = 0, login
            elif failures is None or actions.count("inventory") <= failures:
                exitcode, output = 1, {"inventory_error": self.STATE_READ_RECORD}
            else:
                exitcode, output = 0, owner
            return {"exited": True, "exitcode": exitcode,
                    "out-data": base64.b64encode(json.dumps(output).encode()).decode()}
        clock = [1000.0]

        def sleep(seconds):
            clock[0] += seconds
        log = io.StringIO()
        with contextlib.redirect_stdout(log), patch.object(actor, "command", side_effect=command), \
                patch.object(lane.time, "monotonic", side_effect=lambda: clock[0]), \
                patch.object(lane.time, "sleep", side_effect=sleep):
            result = lane.await_login(actor, 1060.0)
        return result, log.getvalue(), login

    def test_login_poll_before_first_state_snapshot_is_not_a_logged_failure(self):
        # PR #1004 job 135799032962 and PR #1090's autotz run: the login poll
        # read the state file before the compositor's first snapshot, and the
        # retried state-read FileNotFoundError was logged as a failure.
        result, log, login = self.await_login(failures=2)
        self.assertEqual(result, (True, login))
        self.assertEqual(log, "")

    def test_login_deadline_logs_only_the_last_unadmitted_inventory_record(self):
        result, log, login = self.await_login(failures=None)
        self.assertEqual(result, (False, login))
        self.assertEqual(log, "tuna-vm-lane: login deadline: last guest lifecycle inventory failed (exit=1): "
                         + json.dumps(self.STATE_READ_RECORD) + "\n")

    def test_host_rejects_unknown_textual_or_unbounded_records(self):
        record = {"stage": "process-scan", "exception_type": "FileNotFoundError",
                  "code": "observation-exception", "errno": 2, "frames": [["inventory", 470]]}
        self.assertTrue(lane.guest_agent.valid_inventory_error(record))
        generic = "guest lifecycle inventory failed (exit=1)"
        invalid = [None, [], {}, {**record, "message": "private"}, {**record, "stage": "private"},
                   {**record, "exception_type": "private"}, {**record, "code": "private"},
                   {**record, "code": "process-identity-changed"}, {**record, "errno": -1},
                   {**record, "errno": True}, {**record, "returncode": 1},
                   {**{k: v for k, v in record.items() if k != "errno"}, "exception_type": "RuntimeError", "errno": 2},
                   {k: v for k, v in record.items() if k != "frames"}, {**record, "frames": "private"},
                   {**record, "frames": [["private text", 1]]}, {**record, "frames": [["inventory", 0]]},
                   {**record, "frames": [["inventory", True]]}, {**record, "frames": [["inventory"]]},
                   {**record, "frames": [["inventory", 1, 2]]}, {**record, "frames": [["inventory", 1]] * 17},
                   {**record, "frames": [["x" * 65, 1]]}]
        for value in invalid:
            with self.subTest(value=value):
                self.assertEqual(self.transport(json.dumps({"inventory_error": value}))[0], generic)
        self.assertEqual(self.transport(json.dumps({"inventory_error": record, "extra": "private"}))[0], generic)
        self.assertEqual(self.transport(json.dumps({"inventory_error": record}), **{"out-truncated": True})[0], generic)
        self.assertEqual(self.transport("private " * 600)[0], generic)

    def test_tour_public_ui_failure_record_surfaces_unstaged_only(self):
        record = {"stage": "unstaged", "exception_type": "RuntimeError",
                  "code": "observation-exception", "frames": [["_tour_public_ui", 1790]]}
        self.assertTrue(lane.guest_agent.valid_tour_public_ui_error(record))
        message, log = self.transport(json.dumps({"tour_public_ui_error": record}), action="tour-public-ui")
        self.assertEqual(message, "guest lifecycle tour-public-ui failed (exit=1): " + json.dumps(record))
        self.assertEqual(log, "")
        generic = "guest lifecycle tour-public-ui failed (exit=1)"
        invalid = [None, [], {}, {**record, "message": "private"},
                   {**record, "stage": "state-read"}, {**record, "stage": "private"},
                   {**record, "exception_type": "private"}, {**record, "code": "private"},
                   {k: v for k, v in record.items() if k != "frames"}]
        for value in invalid:
            with self.subTest(value=value):
                output = json.dumps({"tour_public_ui_error": value})
                self.assertEqual(self.transport(output, action="tour-public-ui")[0], generic)

    def test_explicit_sync_failure_record_is_logged_and_unstaged_only(self):
        record = {"stage": "unstaged", "exception_type": "CalledProcessError", "returncode": 1,
                  "code": "observation-exception", "frames": [["initialize", 175]]}
        message, log = self.transport(json.dumps({"explicit_sync_error": record}), action="explicit-sync")
        self.assertEqual(message, "guest lifecycle explicit-sync failed (exit=1): " + json.dumps(record))
        self.assertEqual(log, "tuna-vm-lane: explicit-sync failure " + json.dumps(record) + "\n")
        generic = "guest lifecycle explicit-sync failed (exit=1)"
        with_message = {**record, "message": "expected one virtio_gpu render node, found 0 (cards=1)"}
        message, log = self.transport(json.dumps({"explicit_sync_error": with_message}), action="explicit-sync")
        self.assertIn("expected one virtio_gpu render node, found 0", message)
        self.assertIn("expected one virtio_gpu render node, found 0", log)
        for value in (None, {}, {**record, "message": "x" * 201}, {**record, "message": "caf\u00e9"},
                      {**record, "message": 7}, {**record, "stage": "state-read"},
                      {**record, "exception_type": "private"}):
            with self.subTest(value=value):
                output = json.dumps({"explicit_sync_error": value})
                self.assertEqual(self.transport(output, action="explicit-sync")[0], generic)
        self.assertEqual(self.transport(json.dumps({"explicit_sync_error": record, "extra": "private"}),
                                        action="explicit-sync")[0], generic)

    def test_record_explicit_sync_records_pass_and_failure(self):
        recorded = []
        lane.record_explicit_sync(lambda *entry: recorded.append(entry), False, lambda: None)
        lane.record_explicit_sync(lambda *entry: recorded.append(entry), True,
                                  lambda: (_ for _ in ()).throw(RuntimeError("second compositor failed")))
        lane.record_explicit_sync(lambda *entry: recorded.append(entry), True, lambda: None)
        self.assertEqual(recorded[0], ("V-SYNCOBJ", False, "native installed session owner admission failed"))
        self.assertEqual(recorded[1], ("V-SYNCOBJ", False, "second compositor failed"))
        self.assertEqual(recorded[2][:2], ("V-SYNCOBJ", True))


class LifecycleSessionDisplay(unittest.TestCase):
    """tuna-vm-lifecycle reads the session's socket from the compositor, never
    from its pid: the compositor binds the first free wayland-N, as Mutter does."""

    def setUp(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        names = {"listening_wayland_sockets", "session_display"}
        nodes = [n for n in ast.parse(source.read_text()).body
                 if isinstance(n, ast.FunctionDef) and n.name in names]
        self.runtime = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.runtime)
        self.scope = {"pathlib": __import__("pathlib"), "os": os, "stat": __import__("stat"),
                      "RUNTIME": str(self.runtime)}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(source), "exec"), self.scope)

    def listen(self, name, lock=True):
        import socket
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(listener.close)
        listener.bind(str(self.runtime / name))
        listener.listen()
        if lock:
            (self.runtime / (name + ".lock")).touch()
        return listener

    def test_the_compositors_own_locked_socket_is_its_display(self):
        self.listen("wayland-0")
        self.listen("pipewire-0-manager", lock=False)
        self.listen("tuna-wayland-0.control", lock=False)
        (self.runtime / "wayland-1.lock").touch()  # A stale lock, no socket.
        self.assertEqual(self.scope["listening_wayland_sockets"](os.getpid()), ["wayland-0"])
        self.assertEqual(self.scope["session_display"](os.getpid()), "wayland-0")

    def test_no_or_several_sockets_is_refused(self):
        with self.assertRaisesRegex(RuntimeError, "exactly one Wayland socket"):
            self.scope["session_display"](os.getpid())
        self.listen("wayland-0")
        self.listen("wayland-1")
        with self.assertRaisesRegex(RuntimeError, "exactly one Wayland socket"):
            self.scope["session_display"](os.getpid())


class OrcaDepartureProbe(unittest.TestCase):
    """Run 40874548317: after logout gsettings blocked 15 s on the restarting
    user bus; departure needs only the original process and the bus names."""

    def observe(self, session_settings):
        calls = []
        def call(*args, user=False, check=True):
            calls.append(args[0])
            if args[0] == "gsettings":
                return "true"
            if args[0] == "busctl":
                return ""
            return "orca 51.1-1"
        scope = lifecycle_scope("orca_observation", shlex=shlex, json=json, call=call,
                                STATE=SimpleNamespace(read_text=lambda: json.dumps(
                                    {"screen_reader_pid": 41, "screen_reader_state": "active"})),
                                orca_child_diagnostic=lambda state, pid: {"status": "gone"})
        return scope["orca_observation"](session_settings=session_settings), calls

    def test_departure_probe_never_reads_the_ended_sessions_settings(self):
        departed, calls = self.observe(False)
        self.assertNotIn("gsettings", calls)
        self.assertEqual(calls.count("busctl"), 2)
        self.assertIsNone(departed["enabled"])
        self.assertIsNone(departed["owner"])
        live, calls = self.observe(True)
        self.assertIn("gsettings", calls)
        self.assertIs(live["enabled"], True)

    def test_orca_departed_action_uses_the_departure_probe(self):
        source = LIFECYCLE_SOURCE.read_text()
        self.assertIn('observed = orca_observation(session_settings=False)', source)
        # Only a removed user runtime (and with it the user bus) stands in
        # for an empty owner; a missing file while it exists still fails.
        self.assertIn('if pathlib.Path(RUNTIME).is_dir():\n                raise\n'
                      '            observed = {"owner": None, "runtime_removed": True}', source)
        self.assertIn('result = {"original_alive": alive, **observed}', source)


class VmSoak(unittest.TestCase):
    """The nightly lane's bounded soak: guest file transfer and the V-SOAK gate."""
    NAMES = {"SOAK_UNIT", "SOAK_OUT", "SOAK_FILES", "SOAK_CHUNK", "soak_status", "soak_read"}

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.guest = Path(self.temp.name, "guest")
        self.guest.mkdir()
        self.unit = "ActiveState=active\nSubState=exited\nResult=success\nExecMainCode=1\nExecMainStatus=0"
        tree = ast.parse(LIFECYCLE_SOURCE.read_text())
        nodes = [node for node in tree.body
                 if (isinstance(node, ast.FunctionDef) and node.name in self.NAMES)
                 or (isinstance(node, ast.Assign) and getattr(node.targets[0], "id", None) in self.NAMES)]
        self.scope = {"json": json, "os": os, "base64": base64, "hashlib": __import__("hashlib"),
                      "pathlib": __import__("pathlib"),
                      "call": lambda *args, check=True: self.unit if args[0] == "systemctl" else "observer journal"}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(LIFECYCLE_SOURCE), "exec"), self.scope)
        self.scope["SOAK_OUT"] = self.guest
        fixture = Path(__file__).parent / "fixtures/endurance-control.jsonl"
        (self.guest / "presentation.jsonl").write_bytes(fixture.read_bytes())
        (self.guest / "presentation.stderr").write_bytes(b"")
        (self.guest / "provenance.json").write_text(json.dumps({
            "requested_duration_s": 3, "warmup_s": 1, "interval_s": 1,
            "scope": "bounded 3 s rehearsal; not the 24-hour qualification run",
            "source_revision": "a" * 40, "boot_id": "boot", "presentation_workload": {}}))
        samples = [{"elapsed_s": float(t), "pss_kib": 1024, "rss_kib": 2048, "fds": 10, "processes": 3,
                    "presentation": {"frames": 18, "interval_ms": {"count": 1, "p50": 16.0, "p99": 17.0}}}
                   for t in range(4)]
        (self.guest / "samples.jsonl").write_text("".join(json.dumps(s) + "\n" for s in samples))
        (self.guest / "report.json").write_text(json.dumps({
            "complete": True, "samples": 4, "elapsed_s": 3.0, "baseline": samples[1],
            "scope": "bounded 3 s rehearsal; not the 24-hour qualification run"}))

    def guest_call(self, agent_path, action, *arguments, timeout=60):
        if action == "soak-start":
            return {"unit": "tuna-vm-soak", "wayland_display": "wayland-0"}
        if action == "soak-status":
            return json.loads(json.dumps(self.scope["soak_status"]()))
        return json.loads(json.dumps(self.scope["soak_read"](arguments[0], int(arguments[1]))))

    def test_a_full_read_fits_the_guest_agent_reply_bound(self):
        (self.guest / "presentation.jsonl").write_bytes(b"{}\n" * (1 << 20))
        chunk = self.scope["soak_read"]("presentation.jsonl", 0)
        self.assertEqual(len(base64.b64decode(chunk["data"])), self.scope["SOAK_CHUNK"])
        stdout = (json.dumps(chunk) + "\n").encode()
        reply = json.dumps({"return": {"exited": True, "exitcode": 0,
                                       "out-data": base64.b64encode(stdout).decode()},
                            "id": "tuna-qga-0:1"}) + "\n"
        self.assertLess(len(reply), lane.guest_agent.GuestAgent.MAX_REPLY)
        with self.assertRaises(ValueError):
            self.scope["soak_read"]("../etc/shadow", 0)

    def test_status_counts_whole_rows_and_digests_only_after_exit(self):
        with (self.guest / "samples.jsonl").open("a") as stream:
            stream.write('{"elapsed_s": 4')
        self.unit = "ActiveState=active\nSubState=running\nResult=success"
        running = self.scope["soak_status"]()
        self.assertTrue(running["running"])
        self.assertEqual((running["samples"], running["last"]["elapsed_s"]), (4, 3.0))
        self.assertNotIn("sha256", running)
        self.unit = "ActiveState=failed\nSubState=failed\nResult=exit-code\nExecMainStatus=1"
        stopped = self.scope["soak_status"]()
        self.assertFalse(stopped["running"])
        self.assertEqual(set(stopped["sha256"]), set(stopped["files"]))

    def test_transfer_is_reassembled_and_checked(self):
        (self.guest / "presentation.jsonl").write_bytes(os.urandom(900 * 1024))
        status = self.scope["soak_status"]()
        out = Path(self.temp.name, "host")
        out.mkdir()
        with patch.object(lane, "soak_call", self.guest_call):
            self.assertEqual(lane.fetch_soak("qga", str(out), status), [])
            self.assertEqual((out / "presentation.jsonl").read_bytes(),
                             (self.guest / "presentation.jsonl").read_bytes())
            status["sha256"]["report.json"] = "0" * 64
            self.assertEqual(lane.fetch_soak("qga", str(out), status),
                             ["report.json transfer differs from the guest copy"])

    def run_soak(self):
        results = {}
        out = Path(self.temp.name, "host")
        vm = SimpleNamespace(poll=lambda: None)
        qmp = SimpleNamespace(frame=lambda path: Path(path).write_bytes(b"png"))
        with patch.object(lane, "soak_call", self.guest_call), patch.object(lane, "SOAK_POLL_S", 0):
            lane.run_soak(qmp, vm, "qga", str(out), lambda name, ok, desc: results.update({name: (ok, desc)}),
                          3, 1, 1, "a" * 40)
        return results["V-SOAK"], out / "soak"

    def test_complete_soak_publishes_its_summary(self):
        (ok, detail), soak = self.run_soak()
        self.assertTrue(ok, detail)
        self.assertIn("not the 24-hour qualification run", detail)
        self.assertIn("54 native frames", detail)
        for name in ("summary.md", "summary.json", "samples.jsonl", "presentation.jsonl",
                     "status.json", "observer-journal.txt", "soak-start.png", "soak-end.png"):
            self.assertTrue((soak / name).exists(), name)

    def test_failed_observer_fails_the_gate_with_its_reason(self):
        self.unit = "ActiveState=failed\nSubState=failed\nResult=exit-code\nExecMainStatus=1"
        report = json.loads((self.guest / "report.json").read_text())
        report.update(complete=False, failure="critical process exited or restarted")
        (self.guest / "report.json").write_text(json.dumps(report))
        (ok, detail), soak = self.run_soak()
        self.assertFalse(ok)
        self.assertIn("observer unit exit-code (status 1): observer journal", detail)
        self.assertIn("critical process exited or restarted", detail)
        self.assertIn("**FAILED**", (soak / "summary.md").read_text())


class PublishedAutotzAdministrator(unittest.TestCase):
    """The guest half of the published autotz boot's wheel step (#359)."""

    def guest(self, groups, *, running="", status=0, adds=("wheel",)):
        tree = ast.parse(LIFECYCLE_SOURCE.read_text())
        nodes = [node for node in tree.body if isinstance(node, ast.FunctionDef)
                 and node.name in ("administrator_grant", "administrator_session")]
        self.assertEqual(len(nodes), 2)
        changes, state = [], list(groups)

        def call(*argv, check=True, **_kwargs):
            if argv[0] == "pgrep":
                return running
            self.assertEqual(argv, ("id", "-nG", "tuna-test"))
            return " ".join(state)

        def run(argv, **_kwargs):
            changes.append(argv)
            if status == 0:
                state.extend(adds)
            return SimpleNamespace(returncode=status, stderr="")
        scope = {"call": call, "OWNER": SimpleNamespace(pw_name="tuna-test", pw_uid=1000),
                 "subprocess": SimpleNamespace(run=run), "pathlib": SimpleNamespace(Path=self.path),
                 "grp": SimpleNamespace(getgrnam=lambda name: SimpleNamespace(gr_gid=998)),
                 "COMPOSITOR": "tuna-compositor", "SHELL_GTK": "tuna-shell-gtk", "inventory": self.inventory}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(LIFECYCLE_SOURCE), "exec"), scope)
        return scope, changes

    rows = [{"pid": 10, "executable": "tuna-compositor"}, {"pid": 11, "executable": "tuna-shell-gtk"},
            {"pid": 12, "executable": "nautilus"}]
    status = {10: "1000 998", 11: "998 1000", 12: "1000"}

    def inventory(self):
        return {"processes": self.rows}

    def path(self, name):
        pid = int(name.split("/")[2])
        return SimpleNamespace(read_text=lambda: f"Name:\tx\nGroups:\t{self.status[pid]} \n")

    def test_only_a_logged_out_account_outside_wheel_is_changed(self):
        scope, changes = self.guest(["tuna-test"])
        granted = scope["administrator_grant"]()
        self.assertEqual((granted["granted"], granted["problem"]), (True, None))
        self.assertEqual((granted["before"], granted["after"]), (["tuna-test"], ["tuna-test", "wheel"]))
        self.assertEqual(changes, [["usermod", "-aG", "wheel", "tuna-test"]])
        for groups, options in ((["tuna-test", "wheel"], {}), (["tuna-test"], {"running": "31"})):
            with self.subTest(groups=groups, options=options):
                scope, changes = self.guest(groups, **options)
                refused = scope["administrator_grant"]()
                self.assertIs(refused["granted"], False)
                self.assertTrue(refused["problem"])
                self.assertEqual(changes, [])

    def test_a_change_that_did_not_take_exactly_is_a_problem(self):
        for options in ({"status": 6}, {"adds": ()}, {"adds": ("wheel", "root")}):
            with self.subTest(options=options):
                scope, _ = self.guest(["tuna-test"], **options)
                self.assertIs(scope["administrator_grant"]()["granted"], False)

    def test_membership_is_read_from_the_running_compositor_and_shell(self):
        scope, _ = self.guest(["tuna-test", "wheel"])
        self.assertIs(scope["administrator_session"]()["member"], True)
        self.status = {**self.status, 11: "1000"}
        self.assertIs(scope["administrator_session"]()["member"], False)
        self.rows = self.rows[:1]
        self.assertIs(scope["administrator_session"]()["member"], False)


class LockFaillock(unittest.TestCase):
    """V-LOCK-FAILLOCK: the lock screen's password goes through GDM's worker,
    so the login service's pam_faillock applies to it."""

    GUEST = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"

    def guest(self, *names, **globals_):
        tree = ast.parse(self.GUEST.read_text())
        nodes = [n for n in tree.body if (isinstance(n, ast.FunctionDef) and n.name in names)
                 or (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id in names
                                                        for t in n.targets))]
        scope = {"re": re, "pathlib": __import__("pathlib"), **globals_}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(self.GUEST), "exec"), scope)
        return scope

    @staticmethod
    def observation(**changes):
        observed = {
            "enable": {"service": "gdm-password", "deny": 3, "auth_faillock": 3,
                       "account_faillock": 0, "user": "tuna-test", "count": 0, "rows": []},
            "wrong_refusals": [True, True, True],
            "requests": [78, 81, 84, 87],
            "right_refused": True,
            "locked_after_right": True,
            "status": {"user": "tuna-test", "count": 3, "rows": []},
            "reset": {"user": "tuna-test", "count": 0, "rows": []},
            "unlocked_after_reset": True,
        }
        observed.update(changes)
        return observed

    def test_the_gate_passes_only_when_deny_holds_and_the_tally_is_on_record(self):
        ok, detail = lane.lock_faillock_ok(self.observation())
        self.assertTrue(ok, detail)
        self.assertIn("deny=3", detail)

    def test_a_lock_that_accepts_the_right_password_after_three_failures_fails(self):
        # A verifier that cannot record or read the tally (a PAM stack run
        # as the session user): the right password unlocks, nothing listed.
        unlocked = self.observation(right_refused=False, locked_after_right=False,
                                    status={"user": "tuna-test", "count": 0, "rows": []})
        ok, detail = lane.lock_faillock_ok(unlocked)
        self.assertFalse(ok)
        self.assertIn("the right password unlocked", detail)
        self.assertIn("lists 0 failures", detail)
        for broken in (
            self.observation(enable={"service": "gdm-password", "deny": 3, "auth_faillock": 0,
                                     "account_faillock": 0, "count": 0}),
            self.observation(enable={"service": "gdm-password", "deny": 5, "auth_faillock": 3,
                                     "account_faillock": 0, "count": 0}),
            self.observation(wrong_refusals=[True, False, True]),
            # A password that answered another's conversation, or none.
            self.observation(requests=[78, 81, 81, 87]),
            self.observation(requests=[78, None, 84, 87]),
            self.observation(requests=[78, 81, 84]),
            self.observation(status={"count": 2}),
            self.observation(reset={"count": 3}),
            self.observation(unlocked_after_reset=False),
            {"enable": {}},
        ):
            self.assertFalse(lane.lock_faillock_ok(broken)[0], broken)

    @staticmethod
    def event(**fields):
        return "tuna-compositor: lock conversation " + json.dumps({"service": "password", **fields})

    def test_a_refusal_counts_only_for_the_conversation_the_password_answered(self):
        def retired(request, canceled=False, authenticated=False):
            return self.event(event="retired", request=request, retired=True,
                              authenticated=authenticated, canceled=canceled)
        answer = lambda request: self.event(event="answer", request=request, sequence=1)
        denied = "tuna-shell-gtk: lock auth result service=password request={} applied=false"
        self.assertIs(lane.password_refused([answer(4), retired(4), denied.format(4)], 4), True)
        # Not yet told, or never answered: the empty entry or a held answer
        # went to another request.
        self.assertIs(lane.password_refused([answer(4), retired(4)], 4), False)
        self.assertIs(lane.password_refused([retired(4), denied.format(4)], 4), False)
        self.assertIs(lane.password_refused([answer(3), retired(3), denied.format(3)], 4), False)
        self.assertIs(lane.password_refused([answer(4), retired(4, canceled=True), denied.format(4)], 4), False)
        self.assertIs(lane.password_refused([answer(4), retired(4, authenticated=True), denied.format(4)], 4),
                      False)
        self.assertIs(lane.password_refused([answer(4), retired(4, authenticated=None), denied.format(4)], 4),
                      False)
        self.assertIsNone(lane.password_refused(["tuna-compositor: lock conversation {"], 4))
        self.assertIsNone(lane.password_refused(["tuna-compositor: lock conversation [4]"], 4))

    def test_a_core_apps_wrong_password_counts_once_its_answer_is_refused(self):
        begin = lambda request: self.event(event="begin", request=request)
        answer = lambda request: self.event(event="answer", request=request, sequence=1)
        retired = lambda request, **fields: self.event(event="retired", request=request, retired=True,
                                                       **{"authenticated": False, "canceled": False, **fields})
        denied = "tuna-shell-gtk: lock auth result service=password request={} applied=false"
        self.assertIs(lane.answered_password_refused(
            [begin(37), answer(37), retired(37), denied.format(37)]), True)
        # A conversation retired before any answer, or not yet denied, is
        # not the typed password's refusal.
        self.assertIs(lane.answered_password_refused([begin(37), retired(37), denied.format(37)]), False)
        self.assertIs(lane.answered_password_refused([begin(37), answer(37), retired(37)]), False)
        self.assertIs(lane.answered_password_refused(
            [answer(37), retired(37, canceled=True), denied.format(37)]), False)
        self.assertIsNone(lane.answered_password_refused(["tuna-compositor: lock conversation {"]))

    def test_a_password_is_typed_only_into_an_unanswered_question(self):
        begin = lambda request: self.event(event="begin", request=request)
        query = lambda request, service="password": self.event(event="query", request=request,
                                                               service=service, secret=True, sequence=1)
        answer = lambda request: self.event(event="answer", request=request, sequence=1)
        self.assertEqual(lane.open_password_question([begin(9), query(9)]), 9)
        self.assertEqual(lane.open_password_question([begin(9), query(9), answer(9)]), 0)
        self.assertEqual(lane.open_password_question([begin(9), query(9),
                                                      self.event(event="retired", request=9)]), 0)
        self.assertEqual(lane.open_password_question([begin(9), query(9), answer(9), begin(12), query(12)]), 12)
        self.assertEqual(lane.open_password_question([begin(9), query(9, "fingerprint")]), 0)
        # A conversation begun before the mark may run another PAM stack.
        self.assertEqual(lane.open_password_question([query(9)]), 0)
        self.assertEqual(lane.open_password_question(["tuna-shell-gtk: lock auth query service=password"]), 0)
        self.assertIsNone(lane.open_password_question(["tuna-compositor: lock conversation {"]))

    def test_live_polls_read_complete_serial_lines_only(self):
        # Run 46198922339: the poll read the refused second password's
        # receipt while the console was still writing it, and the
        # truncated JSON failed the attempt closed.
        prefix = "[  324.531503] /usr/lib/gdm-wayland-session[1768]: "
        answer = prefix + self.event(event="answer", request=81, sequence=1) + "\n"
        retired = prefix + self.event(event="retired", request=81, retired=True,
                                      authenticated=False, canceled=False, locked=True) + "\n"
        denied = ("[  324.551051] /usr/lib/gdm-wayland-session[1888]: tuna-shell-gtk: lock auth result "
                  "service=password request=81 applied=false\n")
        with tempfile.TemporaryDirectory() as root:
            serial = Path(root, "serial.log")
            for written, refused in ((answer + retired[:90], False), (answer + retired, False),
                                     (answer + retired + denied[:70], False), (answer + retired + denied, True)):
                serial.write_text(written)
                complete = lane.complete_serial(serial)
                self.assertTrue(complete == "" or complete.endswith("\n"))
                self.assertIs(lane.password_refused(lane.session_records(complete), 81), refused, written)
            # Unguarded, the same partial read is a malformed receipt.
            serial.write_text(answer + retired[:90])
            self.assertIsNone(lane.password_refused(lane.session_records(lane.read_text(serial)), 81))

    def test_gdms_reauthentication_worker_is_admitted_as_the_pam_method(self):
        expected = {"pid": 900, "start_ticks": 5000, "serial": 3, "epoch": 2,
                    "origin": {"connection": 1, "request": 7}}
        process = lambda **v: {"pid": 1, "uid": 1000, "ppid": 1, "pgrp": 1, "start_ticks": 1,
                               "executable": "x", "exe_device": 1, "exe_inode": 1, **v}
        desktop = process(pid=900, ppid=800, pgrp=900, start_ticks=5000, executable="tuna-compositor")
        worker = process(pid=950, uid=0, ppid=700, pgrp=950, start_ticks=6000,
                         executable="gdm-session-worker", exe_inode=7)
        delay = process(pid=960, uid=0, ppid=950, pgrp=960, start_ticks=6100, executable="sleep")
        admitted = lane.checked_auth_method(desktop, worker, delay, expected)
        self.assertEqual(admitted["helper"], worker)
        for bad_worker, bad_delay in (
            (dict(worker, start_ticks=4000), delay),   # the session's login worker
            (dict(worker, uid=1000), delay),           # not GDM's root worker
            (worker, dict(delay, ppid=951)),           # not its delay
            (worker, dict(delay, uid=1000)),
            (worker, dict(delay, pgrp=950)),
        ):
            with self.assertRaises(ValueError):
                lane.checked_auth_method(desktop, bad_worker, bad_delay, expected)
        # The private helper keeps its exact checks.
        helper = process(pid=910, ppid=900, pgrp=910, start_ticks=5100, executable="tuna-compositor")
        own_delay = process(pid=911, ppid=910, pgrp=911, start_ticks=5200, executable="sleep")
        self.assertEqual(lane.checked_auth_method(desktop, helper, own_delay, expected)["helper"], helper)
        with self.assertRaises(ValueError):
            lane.checked_auth_method(desktop, dict(helper, ppid=1), own_delay, expected)

    def test_guest_reads_the_login_stack_through_its_includes(self):
        with tempfile.TemporaryDirectory() as root:
            etc, vendor = Path(root, "etc"), Path(root, "usr")
            etc.mkdir()
            vendor.mkdir()
            scope = self.guest("pam_service_file", "pam_stack_modules", PAM_DIRS=(etc, vendor))
            # GDM ships gdm-password in /usr/lib/pam.d (as on Marlin); pambase's
            # stacks are in /etc/pam.d, which wins where both have a service.
            (vendor / "gdm-password").write_text(
                "auth     include        system-local-login\n"
                "account  include        system-local-login\n"
                "-session optional       pam_gnome_keyring.so auto_start\n")
            (etc / "system-local-login").write_text("auth include system-login\naccount include system-login\n")
            (etc / "system-login").write_text("auth substack system-auth\naccount include system-auth\n")
            (vendor / "system-login").write_text("auth required pam_deny.so\n")
            (etc / "system-auth").write_text(
                "#%PAM-1.0\n"
                "auth       required                    pam_faillock.so      preauth\n"
                "-auth      [success=2 default=ignore]  pam_systemd_home.so\n"
                "auth       [success=1 default=bad]     pam_unix.so          try_first_pass nullok\n"
                "auth       [default=die]               pam_faillock.so      authfail\n"
                "auth       required                    pam_faillock.so      authsucc\n"
                "account    required                    pam_unix.so\n")
            rows = scope["pam_stack_modules"]("gdm-password")
            self.assertEqual(scope["pam_stack_modules"]("absent"), [])
        auth = [module for kind, module in rows if kind == "auth"]
        self.assertEqual(auth.count("pam_faillock.so"), 3)
        self.assertNotIn(("auth", "pam_deny.so"), rows)
        self.assertIn(("auth", "pam_systemd_home.so"), rows)
        self.assertIn(("session", "pam_gnome_keyring.so"), rows)
        self.assertIn(("account", "pam_unix.so"), rows)

    def test_guest_parses_faillock_records_without_anything_else(self):
        rows = self.guest("FAILLOCK_ROW", "faillock_rows")["faillock_rows"](
            "tuna-test:\n"
            "When                Type  Source                                           Valid\n"
            "2026-11-21 00:56:25 TTY   /dev/tty2                                            V\n"
            "2026-11-21 00:56:27 SVC   gdm-password                                         V\n"
            "2026-11-21 00:56:29 TTY   /dev/tty2                                            I\n")
        self.assertEqual([row["source"] for row in rows], ["/dev/tty2", "gdm-password", "/dev/tty2"])
        self.assertEqual([row["valid"] for row in rows], ["V", "V", "I"])
        self.assertEqual(rows[0], {"when": "2026-11-21 00:56:25", "type": "TTY",
                                   "source": "/dev/tty2", "valid": "V"})

    def test_guest_takes_only_gdm_workers_started_for_this_lock(self):
        workers = self.guest("GDM_WORKER", "gdm_reauth_workers")["gdm_reauth_workers"]
        desktop = {"start_ticks": 5000}
        row = lambda **v: {"executable": "gdm-session-worker", "uid": 0, "_state": "S",
                           "start_ticks": 6000, **v}
        rows = [row(pid=1), row(pid=2, start_ticks=4000), row(pid=3, uid=1000),
                row(pid=4, _state="Z"), row(pid=5, executable="sleep")]
        self.assertEqual([r["pid"] for r in workers(rows, desktop)], [1])

    def test_guest_observes_gdms_worker_running_the_delayed_stack(self):
        observe = lambda rows: DelayedAuthFailureDiagnostics.observer(
            SimpleNamespace(SOURCE=self.GUEST), rows)["delayed_auth_state"](600, 1500)
        desktop = dict(pid=600, uid=1000, ppid=2, pgrp=2, start_ticks=1500,
                       executable="tuna-compositor", exe_device=1, exe_inode=77,
                       _marked=False, _private=False, _state="S")
        login = dict(desktop, pid=500, uid=0, ppid=1, pgrp=500, start_ticks=1000,
                     executable="gdm-session-worker", exe_inode=5)
        worker = dict(login, pid=650, ppid=500, pgrp=650, start_ticks=1600)
        delay = dict(desktop, pid=660, uid=0, ppid=650, pgrp=660, start_ticks=1650,
                     executable="sleep", exe_inode=78)
        public = lambda row: {k: v for k, v in row.items() if not k.startswith("_")}
        state = observe([desktop, login, worker, delay])
        self.assertIs(state["real_pam_delay_running"], True)
        self.assertEqual(state["helpers"], [public(worker)])
        self.assertEqual(state["delays"], [public(delay)])
        # A delay under the session's login worker is not this lock's method.
        self.assertIs(observe([desktop, login, dict(delay, ppid=500)])["real_pam_delay_running"], False)

    def test_lock_pam_edits_cover_gdms_stack_and_restore_both(self):
        source = self.GUEST.read_text()
        for action in ("delay-unlock", "deny-unlock"):
            branch = source.split(f'elif action == "{action}":', 1)[1].split("elif action ==", 1)[0]
            self.assertIn("unlock_pam_services()", branch, action)
            self.assertIn("override_pam_service(name, ", branch, action)
        restore = source.split('elif action == "restore-unlock":', 1)[1].split("elif action ==", 1)[0]
        self.assertIn("(pathlib.Path(LOCK_PAM).name, LOGIN_SERVICE)", restore)
        self.assertIn("restore_pam_service(name)", restore)
        self.assertIn("raise RuntimeError", restore)

    def test_the_deny_stack_checks_the_password_before_it_refuses(self):
        stack = self.guest("DENY_STACK")["DENY_STACK"].splitlines()
        auth = [line.split()[2] for line in stack if line.split()[0] == "auth"]
        self.assertEqual(auth, ["pam_unix.so", "pam_deny.so"])
        self.assertTrue(all(line.split()[1] == "required" for line in stack))
        self.assertIn("account required pam_deny.so", stack)

    def test_guest_overrides_a_vendor_service_through_etc_and_restores_it(self):
        with tempfile.TemporaryDirectory() as root:
            etc, vendor = Path(root, "etc"), Path(root, "usr")
            etc.mkdir()
            vendor.mkdir()
            scope = self.guest("pam_service_file", "unlock_pam_services", "override_pam_service",
                               "restore_pam_service", PAM_DIRS=(etc, vendor),
                               LOCK_PAM=str(etc / "tuna-lock"), LOGIN_SERVICE="gdm-password")
            (etc / "tuna-lock").write_text("auth include login\n")
            (vendor / "gdm-password").write_text("auth include system-local-login\n")
            self.assertEqual(scope["unlock_pam_services"](), ["tuna-lock", "gdm-password"])
            for name in scope["unlock_pam_services"]():
                scope["override_pam_service"](name, "auth required pam_deny.so\n")
            self.assertEqual(scope["pam_service_file"]("gdm-password"), etc / "gdm-password")
            for name in ("tuna-lock", "gdm-password"):
                self.assertEqual((etc / name).read_text(), "auth required pam_deny.so\n")
            self.assertEqual((vendor / "gdm-password").read_text(), "auth include system-local-login\n")
            self.assertEqual([scope["restore_pam_service"](name) for name in ("tuna-lock", "gdm-password")],
                             [True, True])
            self.assertEqual((etc / "tuna-lock").read_text(), "auth include login\n")
            self.assertEqual(scope["pam_service_file"]("gdm-password"), vendor / "gdm-password")
            self.assertEqual(sorted(path.name for path in etc.iterdir()), ["tuna-lock"])
            self.assertIs(scope["restore_pam_service"]("gdm-password"), False)

    def test_complete_serial_of_a_missing_or_unterminated_journal(self):
        with tempfile.TemporaryDirectory() as root:
            serial = Path(root, "serial.log")
            self.assertEqual(lane.complete_serial(serial), "")
            serial.write_text("no newline yet")
            self.assertEqual(lane.complete_serial(serial), "")
            serial.write_text("one\r\ntwo\npart")
            self.assertEqual(lane.complete_serial(serial), "one\r\ntwo\n")


if __name__ == "__main__":
    unittest.main()
