"""V-USB-PROTECTION's judgement, its drive against a scripted session, and
the guest probe's sysfs reading and restore; no VM."""
import ast
import copy
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock
from unittest.mock import patch
sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import vm_usb_protection as gate

TABLET = {"name": "1-1", "vendor": "0627", "product": "0001", "serial": "28754", "authorized": 1,
          "interfaces": {"1-1:1.0": "usbhid"}}


class Session:
    """A guest with gsd's usb-protection plugin and USBGuard as GNOME 51 and
    USBGuard 1.1.4 behave, plus the faults the gate must catch."""

    def __init__(self, fault=None):
        self.fault = fault
        self.locked = self.protection = self.running = False
        self.sticks, self.nodes, self.actions, self.inputs, self.plugs = {}, set(), [], [], []
        self.keyboards = []
        self.stopped = 0
        self.dark = fault in ("blanked", "blanks-again", "stays-dark")
        # The inventory after which a "slow-unlock" password takes effect.
        self.looks, self.unlocks_at = 0, None
        # gsd missed its one attempt to open the policy; a restart is another.
        self.opened = fault not in ("opens-after-restart", "never-opens", "restart-fails", "diagnose-fails")

    @property
    def session_is_locked(self):
        """The manager's SessionIsLocked, which gsd reads for a keyboard."""
        if self.fault == "never-says-locked":
            return False
        return self.locked or (self.fault == "stays-session-locked" and "seen-lock" in self.actions)

    @property
    def parameter(self):
        if self.fault == "policy-never-blocks" or not self.protection or not self.locked:
            return "block" if self.fault == "stays-blocked" and "seen-lock" in self.actions else "apply-policy"
        return "block"

    def cmd(self, command, **arguments):
        if command == "human-monitor-command":
            return "bus: xhci.0\n  type usb-bus\n  dev: usb-tablet\n"
        if command == "blockdev-add":
            assert arguments["driver"] == "null-co", arguments
            self.nodes.add(arguments["node-name"])
        elif command == "device_add":
            keyboard = arguments["driver"] == "usb-kbd"
            assert keyboard or (arguments["driver"] == "usb-storage" and arguments["drive"] in self.nodes), arguments
            assert arguments["bus"] == "xhci.0", arguments
            allowed = self.parameter == "apply-policy"
            if self.fault == "blocks-when-off" and not self.protection:
                allowed = False
            if keyboard:
                assert not self.sticks, "the keyboard is plugged in alone"
                self.keyboards.append((self.protection, self.locked, self.session_is_locked))
                # gsd authorizes a HID only device while SessionIsLocked.
                allowed = allowed or (self.session_is_locked and self.fault != "keyboard-stays-blocked")
            else:
                self.plugs.append((self.protection, self.locked))
                if self.fault == "admits-disk-while-locked" and self.protection:
                    allowed = True
                if self.fault == "admits-second-disk" and self.keyboards:
                    allowed = True
            self.sticks[arguments["id"]] = {"serial": arguments["serial"], "allowed": allowed, "keyboard": keyboard}
            if keyboard and self.fault == "observe-fails-with-keyboard":
                self.fault = "observe-fails"
        elif command == "device_del":
            if self.sticks.pop(arguments["id"], None) is None:
                raise RuntimeError("device_del: not found")
        elif command == "blockdev-del":
            self.nodes.discard(arguments["node-name"])
        else:
            raise AssertionError(command)

    def observation(self):
        devices, decisions = [dict(TABLET)], ['4: allow id 0627:0001 serial "28754" name "QEMU USB Tablet"']
        for index, stick in enumerate(self.sticks.values()):
            allowed = stick["allowed"]
            vendor, driver = ("0627", "usbhid") if stick["keyboard"] else ("46f4", "usb-storage")
            devices.append({"name": f"1-{index + 5}", "vendor": vendor, "product": "0001", "serial": stick["serial"],
                            "authorized": int(allowed), "interfaces": {"1-5:1.0": driver} if allowed else {}})
            decisions.append(f'{index + 9}: {"allow" if allowed else "block"} id {vendor}:0001 '
                             f'serial "{stick["serial"]}"')
        return {"available": True, "parameter": self.parameter, "devices": devices, "decisions": decisions,
                "rules": ['1: allow id 0627:0001']
                + ['7: allow id *:* label "GNOME_SETTINGS_DAEMON_RULE"'] * self.opened,
                "settings": {"usb-protection": str(self.protection).lower(), "usb-protection-level": "'lockscreen'"},
                "locked": self.locked, "screensaver_active": self.locked,
                "session_is_locked": self.session_is_locked,
                "power_save_mode": self.power_save_mode}

    @property
    def power_save_mode(self):
        return 3 if self.dark else 0

    def run(self, action, *arguments, timeout=30):
        self.actions.append(action)
        if action == "usbguard-start":
            self.running = True
            if self.fault == "start-fails":
                return {"fixture_error": "systemctl start usbguard.service exited 1: usbguard did not start"}
            return {"version": "usbguard 1.1.4-14", "shipped": self.fault == "shipped",
                    "available_before": False, "active_before": [], "stock_authorized": False,
                    "baseline": [dict(TABLET)], **self.observation()}
        if action == "usbguard-protection":
            self.protection = arguments == ("true",)
            return {}
        if action == "usbguard-observe":
            if self.fault == "observe-fails":
                return {"fixture_error": "usbguard list-devices exited 1"}
            return self.observation()
        if action == "usbguard-diagnose":
            assert self.running and int(arguments[0]) >= 1, "collected before usbguard-stop, since the gate started"
            if self.fault == "diagnose-fails":
                raise TimeoutError("guest agent")
            return {"usbguard.service": "a journal tail"}
        if action == "usbguard-restart-plugin":
            if self.fault == "restart-fails":
                return {"fixture_error": "RuntimeError: a restarted gsd-usb-protection"}
            self.opened = self.fault != "never-opens"
            return {}
        if action == "usbguard-stop":
            self.running, self.stopped = False, self.stopped + 1
            if self.fault == "left-dark":
                self.dark = True
            if self.fault in ("left-locked", "slow-unlock"):
                self.locked = True
            if self.fault == "left-locked-dark":
                self.locked = self.dark = True
            return {"restored": self.fault != "not-restored", "errors": []}
        if action == "lock-session":
            self.locked = True
            if self.protection:
                self.actions.append("seen-lock")
            return {}
        if action == "unlock-session":
            assert not any(stick["keyboard"] for stick in self.sticks.values()), "the keyboard goes before the unlock"
            self.locked = False
            if self.fault == "admits-on-unlock":
                for stick in self.sticks.values():
                    stick["allowed"] = True
            return {}
        assert action == "inventory", action
        self.looks += 1
        if self.fault == "first-look-fails" and self.looks == 1:
            return {"stage": "state-parse", "exception_type": "JSONDecodeError"}
        state = {"locked": self.locked, "power_save_mode": self.power_save_mode, "rendered_frames": self.looks}
        if self.fault == "locks-again" and self.looks == 1:
            self.locked = True
        if self.unlocks_at == self.looks:
            self.locked = False
        return {"state": state}

    def keys(self, *names):
        assert not self.locked, "a wake key never reaches the lock screen"
        self.actions.append("input")
        self.inputs.append(names)
        # "blanks-again": gsd-power's late blank lands right after the first key.
        if self.fault != "stays-dark" and not (self.fault == "blanks-again" and len(self.inputs) == 1):
            self.dark = False
        if self.fault == "locks-on-key" and len(self.inputs) == 1:
            self.locked = True

    def password_unlock(self):
        assert self.locked, "the password is never typed into an unlocked session"
        self.actions.append("input")
        self.inputs.append("password")
        if self.fault == "slow-unlock":
            self.unlocks_at = self.looks + 3
        else:
            self.locked = False


def bus_from_qtree(text):
    return re.search(r"bus: (\S+)", text).group(1)


FAST = dict(POLL=0.005, HOLD=0.01, LOCK_TIMEOUT=0.1, POLICY_TIMEOUT=0.1, DEVICE_TIMEOUT=0.1, RECOVER_TIMEOUT=0.2,
            WAKE_INTERVAL=0.04)


@patch.multiple(gate, **FAST)
class Drive(unittest.TestCase):
    def drive(self, session):
        records, error = [], None
        with tempfile.TemporaryDirectory() as evidence:
            try:
                gate.run(session, session, evidence, lambda *args: records.append(args), session.password_unlock,
                         bus_from_qtree)
            except RuntimeError as caught:
                error = caught
            written = json.loads(Path(evidence, "usb-protection.json").read_text())
        self.assertEqual(len(records), 1)
        self.assertEqual(records[0][0], "V-USB-PROTECTION")
        self.assertFalse(session.sticks, "every hotplugged stick is removed")
        self.assertEqual(session.stopped, 1, "USBGuard never outlives the gate")
        self.assertFalse(session.locked)
        return records[0][1], records[0][2], written, error

    @staticmethod
    def recovery(written):
        return [(value["locked"], value["power_save_mode"], value["sent"]) for value in written["recovery"]]

    def fails(self, fault, text):
        ok, detail, written, error = self.drive(Session(fault))
        self.assertFalse(ok)
        self.assertIn(text, detail)
        return written, error

    def test_lock_time_policy_with_its_controls_passes(self):
        session = Session()
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        # Off while locked (control), on while locked before and after the
        # keyboard, on once unlocked.
        self.assertEqual(session.plugs, [(False, True), (True, True), (True, True), (True, False)])
        self.assertEqual(session.keyboards, [(True, True, True)])
        # No input until the gate's own steps are over; then only the key that
        # gives the next gate a fresh idle timer, though the session was lit.
        self.assertEqual(session.inputs, [("ctrl",)])
        self.assertGreater(session.actions.index("input"), session.actions.index("usbguard-stop"))
        self.assertIsNone(written["error"])
        self.assertTrue(all(value["power_save_mode"] == 0 for value in written["samples"]))
        self.assertEqual(self.recovery(written), [(False, 0, None), (False, 0, "ctrl"), (False, 0, None)])
        self.assertIsNone(written["recovery_note"])
        self.assertNotIn("note:", detail)
        self.assertNotIn("usbguard-restart-plugin", session.actions)
        self.assertNotIn("usbguard-diagnose", session.actions)
        self.assertIsNone(written["setup_retry"])
        self.assertEqual(written["diagnostics"], {})

    def test_a_policy_that_opens_after_the_one_restart_passes_with_a_note(self):
        session = Session("opens-after-restart")
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertEqual(session.actions.count("usbguard-restart-plugin"), 1)
        self.assertLess(session.actions.index("usbguard-diagnose"), session.actions.index("usbguard-restart-plugin"))
        self.assertIn("note: setup retried once", detail)
        self.assertIn("allow_rule=False", detail)
        self.assertIs(written["setup_retry"]["opened"], True)
        self.assertEqual(written["setup_retry"]["last"]["step"], "off-unlocked")
        self.assertEqual(written["diagnostics"], {"off-unlocked": {"usbguard.service": "a journal tail"}})
        self.assertEqual(session.plugs, [(False, True), (True, True), (True, True), (True, False)])

    def test_a_policy_that_never_opens_fails_with_its_last_state(self):
        session = Session("never-opens")
        ok, detail, written, error = self.drive(session)
        self.assertFalse(ok)
        self.assertIsNone(error)
        self.assertIn("gsd never opened USBGuard's policy with usb-protection off", detail)
        for state in ("protection=False", "allow_rule=False", "parameter=apply-policy", "locked=False",
                      "unlocked=True", "power_save_mode=0"):
            self.assertIn(state, written["error"])
        self.assertIn("note: setup retried once", detail)
        self.assertEqual(session.actions.count("usbguard-restart-plugin"), 1)
        self.assertIs(written["setup_retry"]["opened"], False)
        self.assertEqual(sorted(written["diagnostics"]), ["failed", "off-unlocked"])
        self.assertEqual(session.plugs, [])

    def test_a_failed_restart_fails_the_gate_and_keeps_the_note(self):
        session = Session("restart-fails")
        ok, detail, written, error = self.drive(session)
        self.assertFalse(ok)
        self.assertIsNone(error)
        self.assertIn("a restarted gsd-usb-protection", detail)
        self.assertIn("allow_rule=False", detail)
        self.assertIs(written["setup_retry"]["opened"], False)

    def test_failed_diagnostics_change_neither_the_verdict_nor_the_cleanup(self):
        session = Session("diagnose-fails")
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertIn("TimeoutError", written["diagnostics"]["off-unlocked"]["error"])

    def test_a_later_failure_is_diagnosed_once_and_never_retried(self):
        session = Session("policy-never-blocks")
        ok, detail, written, _ = self.drive(session)
        self.assertFalse(ok)
        self.assertNotIn("usbguard-restart-plugin", session.actions)
        self.assertEqual(session.actions.count("usbguard-diagnose"), 1)
        self.assertEqual(list(written["diagnostics"]), ["failed"])
        self.assertNotIn("setup retried", detail)

    def test_an_unlocked_dark_session_is_woken_by_a_key_and_noted(self):
        session = Session("left-dark")
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, "waking on unlock is V-UNLOCK-WAKE's subject: " + detail)
        self.assertIsNone(error)
        self.assertEqual(session.inputs, [("ctrl",)])
        note = "the session was unlocked but dark before recovery input"
        self.assertIn("note: " + note, detail)
        self.assertIn(note, written["recovery_note"])
        self.assertEqual(self.recovery(written), [(False, 3, None), (False, 3, "ctrl"), (False, 0, None)])
        self.assertEqual(set(written["recovery"][0]),
                         {"elapsed", "locked", "power_save_mode", "rendered_frames", "sent"})

    def test_a_locked_session_is_unlocked_by_password(self):
        session = Session("left-locked")
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertEqual(session.inputs, ["password"])
        self.assertEqual(self.recovery(written), [(True, 0, None), (True, 0, "password"), (False, 0, None)])
        self.assertIsNone(written["recovery_note"])

    def test_a_session_that_locks_after_the_first_sample_is_unlocked_by_password(self):
        for fault, inputs in (("locks-again", ["password"]), ("locks-on-key", [("ctrl",), "password"])):
            with self.subTest(fault):
                session = Session(fault)
                ok, detail, written, error = self.drive(session)
                self.assertTrue(ok, detail)
                self.assertIsNone(error)
                self.assertEqual(session.inputs, inputs)
                self.assertEqual(self.recovery(written)[0], (False, 0, None))
                self.assertEqual(self.recovery(written)[-1], (False, 0, None))

    def test_a_password_still_being_checked_is_not_typed_again(self):
        session = Session("slow-unlock")
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertEqual(session.inputs, ["password"])
        self.assertEqual(self.recovery(written)[-3:], [(True, 0, None), (True, 0, None), (False, 0, None)])

    def test_a_failed_first_sample_still_records_one_verdict_and_recovers(self):
        session = Session("first-look-fails")
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertIn("state-parse", written["recovery_note"])
        self.assertIn("note: ", detail)
        self.assertEqual(session.inputs, [("ctrl",)])

    def test_a_lock_that_never_blocks_fails(self):
        self.fails("policy-never-blocks", "InsertedDevicePolicy never became block")

    def test_a_policy_that_outlives_the_lock_fails(self):
        self.fails("stays-blocked", "never returned to apply-policy")

    def test_a_block_that_the_setting_did_not_cause_fails(self):
        self.fails("blocks-when-off", "with usb-protection off")

    def test_a_stick_admitted_by_the_unlock_alone_fails(self):
        self.fails("admits-on-unlock", "authorized by the unlock")

    def test_a_keyboard_that_stays_blocked_while_locked_fails(self):
        written, error = self.fails("keyboard-stays-blocked", "a keyboard plugged in while locked was not admitted")
        self.assertIsNone(error)
        self.assertEqual(written["samples"][-1]["step"], "unplugged", "the later steps still run")

    def test_a_disk_admitted_while_locked_fails(self):
        self.fails("admits-disk-while-locked", "a device plugged in while locked did not stay blocked")
        self.fails("admits-second-disk", "a device plugged in while locked after the keyboard did not stay blocked")

    def test_a_session_manager_that_never_says_locked_fails(self):
        written, _ = self.fails("never-says-locked", "SessionIsLocked was not true on the locked session")
        self.assertFalse(any(value["session_is_locked"] for value in written["samples"]))

    def test_a_session_is_locked_that_outlives_the_lock_fails(self):
        self.fails("stays-session-locked", "SessionIsLocked was not false after the unlock")

    def test_a_failure_with_the_keyboard_plugged_in_still_removes_it(self):
        session = Session("observe-fails-with-keyboard")
        ok, detail, _, error = self.drive(session)
        self.assertFalse(ok)
        self.assertIsNone(error)
        self.assertIn("usbguard list-devices exited 1", detail)
        self.assertEqual(len(session.keyboards), 1)

    def test_an_image_that_ships_usbguard_fails_the_disposition(self):
        self.fails("shipped", "ships usbguard")

    def test_a_failed_start_is_recorded_and_still_cleaned_up(self):
        written, error = self.fails("start-fails", "usbguard did not start")
        self.assertIsNone(error)
        self.assertIn("usbguard did not start", written["error"])

    def test_a_blanked_output_is_lit_again_for_the_rest_of_the_tour(self):
        session = Session("blanked")
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertEqual(session.inputs, [("ctrl",)])
        self.assertEqual(self.recovery(written), [(False, 3, None), (False, 3, "ctrl"), (False, 0, None)])

    def test_a_blank_that_lands_after_the_first_key_is_lit_again(self):
        session = Session("blanks-again")
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertEqual(session.inputs, [("ctrl",), ("ctrl",)])
        self.assertEqual(self.recovery(written)[-1], (False, 0, None))
        sent = [value["elapsed"] for value in written["recovery"] if value["sent"]]
        self.assertGreaterEqual(sent[1] - sent[0], 0.02, "keys are spaced, not sent on every poll")

    def test_an_output_still_dark_after_the_password_is_lit_again(self):
        session = Session("left-locked-dark")
        ok, detail, written, error = self.drive(session)
        self.assertTrue(ok, detail)
        self.assertIsNone(error)
        self.assertEqual(session.inputs, ["password", ("ctrl",)])
        self.assertEqual(self.recovery(written),
                         [(True, 3, None), (True, 3, "password"), (False, 3, "ctrl"), (False, 0, None)])

    def test_an_output_that_stays_dark_stops_the_tour_and_says_so(self):
        ok, detail, written, error = self.drive(Session("stays-dark"))
        self.assertTrue(ok, detail)
        self.assertIn("did not come back unlocked and lit", str(error))
        self.assertIn("locked=False at PowerSaveMode 3", str(error))
        self.assertIn("'power_save_mode': 3", str(error))
        self.assertEqual(self.recovery(written)[-1][:2], (False, 3))

    def test_an_unrestored_guest_fails_and_stops_the_tour(self):
        _, error = self.fails("not-restored", "not restored")
        self.assertIsNotNone(error)


class Problems(unittest.TestCase):
    def setUp(self):
        session = Session()
        with tempfile.TemporaryDirectory() as evidence, patch.multiple(gate, **FAST):
            gate.run(session, session, evidence, lambda *args: None, session.password_unlock, bus_from_qtree)
            self.report = json.loads(Path(evidence, "usb-protection.json").read_text())

    def test_nothing_observed_never_passes(self):
        self.assertTrue(gate.problems({"start": None, "samples": [], "stop": None, "error": None}))
        for step in gate.STEPS:
            report = copy.deepcopy(self.report)
            report["samples"] = [value for value in report["samples"] if value["step"] != step]
            self.assertTrue(gate.problems(report), step)

    def test_one_authorized_sample_in_the_hold_fails(self):
        held = [value for value in self.report["samples"] if value["step"] == "on-locked-plugged"]
        held[-1]["stick"].update(authorized=1, interfaces={"1-5:1.0": "usb-storage"})
        self.assertIn("did not stay blocked", "; ".join(gate.problems(self.report)))

    def test_the_keyboard_counts_only_while_the_lock_and_the_block_hold(self):
        for change in ({"locked": False}, {"parameter": "apply-policy"}, {"session_is_locked": False}):
            report = copy.deepcopy(self.report)
            [value for value in report["samples"] if value["step"] == "on-locked-keyboard"][-1].update(change)
            self.assertIn("a keyboard plugged in while locked", "; ".join(gate.problems(report)), change)

    def test_a_missing_stick_is_not_a_blocked_one(self):
        for value in self.report["samples"]:
            if value["step"] == "on-locked-plugged":
                value.update(stick=None, decision=None)
        self.assertIn("did not stay blocked", "; ".join(gate.problems(self.report)))

    def test_deauthorizing_the_guests_own_devices_fails(self):
        self.report["start"]["devices"][0]["authorized"] = 0
        self.assertIn("already plugged in", "; ".join(gate.problems(self.report)))


def guest(*names, **scope):
    source = ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
    body = [node for node in ast.parse(source.read_text()).body
            if isinstance(node, ast.FunctionDef) and node.name in names]
    assert len(body) == len(names), names
    scope |= {"pathlib": __import__("pathlib"), "os": __import__("os")}
    exec(compile(ast.Module(body=body, type_ignores=[]), str(source), "exec"), scope)
    return scope


class Guest(unittest.TestCase):
    def test_diagnostics_are_bounded_tails_and_one_failure_keeps_the_rest(self):
        commands = []

        def call(*args):
            commands.append(args)
            if "--unit=polkit.service" in args:
                raise subprocess.CalledProcessError(1, args, stderr="no journal")
            return "x" * 9000 + "end"
        plugin = "org.gnome.SettingsDaemon.UsbProtection"
        scope = guest("usbguard_diagnose", call=call, subprocess=subprocess, OWNER=SimpleNamespace(pw_uid=1000),
                      USB_PROTECTION=plugin, USBGUARD_UNITS=("usbguard.service", "usbguard-dbus.service"),
                      USBGUARD_JOURNAL_LINES=80, USBGUARD_JOURNAL_CHARS=6000)
        tails = scope["usbguard_diagnose"]("42")
        self.assertEqual(list(tails), ["usbguard.service", "usbguard-dbus.service", "polkit.service",
                                       plugin + ".service"])
        self.assertIn("CalledProcessError", tails.pop("polkit.service"))
        for tail in tails.values():
            self.assertEqual(len(tail), 6000)
            self.assertTrue(tail.endswith("end"))
        for command in commands:
            self.assertIn("--since=-42s", command)
            self.assertIn("--lines=80", command)
        # The probe is root, whose own --user-unit would match root's units.
        self.assertIn(f"_SYSTEMD_USER_UNIT={plugin}.service", commands[-1])
        self.assertIn("_UID=1000", commands[-1])

    def test_the_setup_retry_waits_for_the_restarted_plugin_to_be_available(self):
        steps = []
        scope = guest("usbguard_restart_plugin", restart_usb_protection=lambda: steps.append("restart"),
                      usb_protection_available=lambda: True,
                      await_fixture=lambda predicate, timeout, what: steps.append(predicate()))
        scope["usbguard_restart_plugin"]()
        self.assertEqual(steps, ["restart", True])

    def test_only_gsds_usb_notices_are_closed(self):
        with tempfile.TemporaryDirectory() as temporary:
            queue, closed = Path(temporary, ".local/state/tuna-shell/notifications.json"), []
            queue.parent.mkdir(parents=True)

            def call(*args, user=False):
                self.assertTrue(user)
                self.assertEqual(args[6:8], ("CloseNotification", "u"))
                closed.append(args[8])
                kept = [row for row in json.loads(queue.read_text())["notifications"] if str(row["id"]) != args[8]]
                queue.write_text(json.dumps({"notifications": kept}))
            scope = guest("usb_protection_notices", "close_usb_protection_notices", json=json, call=call,
                          OWNER=SimpleNamespace(pw_dir=temporary), await_fixture=lambda predicate, *_: self.assertTrue(predicate()))
            scope["close_usb_protection_notices"]()
            queue.write_text(json.dumps({"notifications": [
                {"id": 3, "app": "Mail"}, {"id": 4, "app": "USB Protection"}]}))
            scope["close_usb_protection_notices"]()
            self.assertEqual(closed, ["4"])
            self.assertEqual(json.loads(queue.read_text())["notifications"], [{"id": 3, "app": "Mail"}])

    def test_the_bridge_is_ready_only_once_the_daemon_answers_through_it(self):
        # usbguard-dbus owns its name before it reaches the daemon.
        refused = subprocess.CalledProcessError(1, "busctl", stderr="NoServer: not connected to the daemon")
        for answer, ready in ((refused, False), ("", False), ('s "apply-policy"', True)):
            call = mock.Mock(side_effect=[answer])
            scope = guest("usbguard_bridge_ready", call=call, subprocess=subprocess)
            self.assertIs(scope["usbguard_bridge_ready"](), ready)

    def test_gsd_restarts_after_the_bridge_is_ready(self):
        source = (ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle").read_text()
        start = source[source.index("def usbguard_start("):source.index("def usbguard_protection(")]
        self.assertLess(start.index("usbguard_bridge_ready"), start.index("restart_usb_protection()"))

    def test_sysfs_devices_are_read_and_their_authorization_restored(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)

            def device(name, **files):
                (root / name).mkdir()
                for key, value in files.items():
                    (root / name / key).write_text(value + "\n")
            device("usb1", idVendor="1d6b", idProduct="0002", authorized="1", authorized_default="1")
            device("1-1", idVendor="0627", idProduct="0001", serial="28754", authorized="1")
            device("1-1:1.0", bInterfaceClass="03")
            (root / "drivers-usbhid").mkdir()
            (root / "1-1:1.0/driver").symlink_to(root / "drivers-usbhid")
            device("1-5", idVendor="46f4", idProduct="0001", serial="TUNAUSB1", authorized="0")
            scope = guest("usb_devices", "restore_usb_authorization")
            before = scope["usb_devices"](root)
            rows = {row["name"]: row for row in before}
            self.assertEqual(sorted(rows), ["1-1", "1-5", "usb1"])
            self.assertEqual(rows["1-1"]["interfaces"], {"1-1:1.0": "drivers-usbhid"})
            self.assertEqual((rows["1-5"]["authorized"], rows["1-5"]["interfaces"]), (0, {}))
            self.assertEqual(rows["usb1"]["authorized_default"], 1)
            # What USBGuard leaves behind with RestoreControllerDeviceState=false.
            (root / "usb1/authorized_default").write_text("0\n")
            (root / "1-1/authorized").write_text("0\n")
            scope["restore_usb_authorization"](before, root)
            self.assertEqual(scope["usb_devices"](root), before)


if __name__ == "__main__":
    unittest.main()
