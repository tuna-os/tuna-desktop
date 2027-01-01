#!/usr/bin/env python3
"""V-LOCK-SMARTCARD-UNLOCK's judgement, its drive against a scripted session,
the guest sssd/certmap helpers in tuna-vm-lifecycle, and the Containerfile.smartcard
contracts (#3123, P-LK-02).
"""
import ast
import base64
import json
import os
import pathlib
import re
import runpy
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import vm_lock_smartcard_unlock as gate  # noqa: E402


GOOD_TRACE = [
    'tuna-shell-gtk: lock auth select service=smartcard',
    'tuna-compositor: lock conversation {"event": "begin", "service": "password", "backend": "gdm"}',
    'tuna-compositor: lock conversation {"event": "query", "service": "password", "sequence": 1, "secret": true}',
    'tuna-compositor: lock conversation {"event": "retired", "service": "password", "authenticated": false, "canceled": true}',
    'tuna-compositor: lock conversation {"event": "begin", "service": "smartcard", "backend": "gdm"}',
    'tuna-compositor: lock verification backend {"service": "gdm-smartcard", "backend": "gdm"}',
    'tuna-compositor: lock conversation {"event": "query", "service": "smartcard", "sequence": 1, "secret": true}',
    'tuna-shell-gtk: lock auth query service=smartcard step=1 secret=true question=PIN for tuna-test',
    'tuna-compositor: lock conversation {"event": "info", "service": "smartcard", "text": "Authentication failure"}',
    'tuna-compositor: lock conversation {"event": "retired", "service": "smartcard", "authenticated": false, "canceled": false}',
    'tuna-compositor: lock conversation {"event": "begin", "service": "smartcard", "backend": "gdm"}',
    'tuna-compositor: lock conversation {"event": "query", "service": "smartcard", "sequence": 1, "secret": true}',
    'tuna-shell-gtk: lock auth query service=smartcard step=1 secret=true question=PIN for tuna-test',
    'tuna-compositor: lock conversation {"event": "retired", "service": "smartcard", "authenticated": true, "canceled": false}',
]


def good_report():
    return {
        "gate": gate.GATE,
        "start": {
            "pam_file": "/etc/pam.d/gdm-smartcard",
            "pam_sha256": "aed7b0c69640bab7dc28c3cf8b4bb4334066dd3c34c67f8e0200c9ab8daeff13",
            "modules": [{"type": "auth", "control": "requisite", "module": "pam_sss.so"}],
            "missing_modules": [],
            "packages": {
                "sssd": "sssd 2.13.3-1",
                "opensc": "opensc 0.27.1-3",
                "pcsclite": "pcsclite 2.5.5-1",
                "ccid": "ccid 1.8.4-1",
                "gdm": "gdm 51.2-1",
            },
            "shipped_package": "tuna-desktop 1.0.0beta.4-1",
            "tested_package": "tuna-desktop 1.0.0beta.5-1",
            "pcscd_socket": {"enabled": True, "active": True},
            "sssd_service": {"active": True},
            "previous": "false\n",
            "enabled": True,
        },
        "steps": [
            {"step": "before", "elapsed": 0.1, "locked": False},
            {"step": "locked", "elapsed": 0.6, "locked": True},
            {"step": "choose", "elapsed": 1.2, "locked": True},
            {"step": "first_prompt", "elapsed": 1.8, "locked": True},
            {"step": "wrong_pin", "elapsed": 2.4, "locked": True},
            {"step": "hold_wrong", "elapsed": 3.5, "locked": True},
            {"step": "retry_prompt", "elapsed": 4.9, "locked": True},
            {"step": "correct_pin", "elapsed": 5.5, "locked": True},
            {"step": "unlocked", "elapsed": 6.2, "locked": False},
        ],
        "inputs": [
            {"step": "wrong_pin", "sent": "wrong_pin"},
            {"step": "correct_pin", "sent": "pin"},
        ],
        "trace": gate.conversation(GOOD_TRACE),
        "stop": {"restored": True, "errors": []},
    }


class Judgement(unittest.TestCase):
    def test_good_report_passes_and_names_shipped_and_tested_versions(self):
        ok, detail = gate.judge(good_report())
        self.assertTrue(ok, detail)
        self.assertIn("tuna-desktop 1.0.0beta.4-1", detail)
        self.assertIn("tuna-desktop 1.0.0beta.5-1", detail)

    def test_start_preflight_failures(self):
        bad_cases = [
            ("missing_start", lambda r: r.__setitem__("start", None)),
            ("fixture_error", lambda r: r["start"].__setitem__("fixture_error", "boom")),
            ("missing_modules", lambda r: r["start"].__setitem__("missing_modules", ["pam_sss.so"])),
            ("pcscd_inactive", lambda r: r["start"].__setitem__("pcscd_socket", {"enabled": True, "active": False})),
            ("pcscd_disabled", lambda r: r["start"].__setitem__("pcscd_socket", {"enabled": False, "active": True})),
            ("sssd_inactive", lambda r: r["start"].__setitem__("sssd_service", {"active": False})),
            ("setting_not_enabled", lambda r: r["start"].__setitem__("enabled", False)),
            ("missing_shipped_pkg", lambda r: r["start"].__setitem__("shipped_package", "")),
            ("missing_tested_pkg", lambda r: r["start"].__setitem__("tested_package", "")),
        ]
        for label, mutate in bad_cases:
            with self.subTest(label=label):
                report = good_report()
                mutate(report)
                ok, _ = gate.judge(report)
                self.assertFalse(ok, label)

    def test_insert_card_prompt_rejected_because_emulated_card_missing(self):
        report = good_report()
        lines = [
            "tuna-shell-gtk: lock auth query service=smartcard step=1 secret=true "
            f"question={gate.INSERT_CARD}"
            if line.startswith("tuna-shell-gtk: lock auth query service=smartcard ")
            else line
            for line in GOOD_TRACE
        ]
        report["trace"] = gate.conversation(lines)
        ok, detail = gate.judge(report)
        self.assertFalse(ok)
        self.assertIn("insert", detail.lower())

    def test_missing_asked_pin_prompt_rejected(self):
        report = good_report()
        report["trace"] = [row for row in report["trace"] if row.get("kind") != "asked"]
        ok, detail = gate.judge(report)
        self.assertFalse(ok)
        self.assertIn("pin prompt", detail.lower())

    def test_smartcard_unavailable_rejected(self):
        report = good_report()
        report["trace"].append({"kind": "conversation", "event": "unavailable", "service": "smartcard"})
        ok, _ = gate.judge(report)
        self.assertFalse(ok)

    def test_password_fallback_unlock_rejected(self):
        report = good_report()
        report["trace"][-1] = {
            "kind": "conversation",
            "event": "retired",
            "service": "password",
            "authenticated": True,
            "canceled": False,
        }
        ok, _ = gate.judge(report)
        self.assertFalse(ok)

    def test_wrong_pin_must_hold_locked_at_least_min_hold(self):
        report = good_report()
        for row in report["steps"]:
            if row["step"] in ("hold_wrong", "retry_prompt"):
                row["elapsed"] = 2.6  # only 0.2s after wrong_pin at 2.4
        ok, _ = gate.judge(report)
        self.assertFalse(ok)

    def test_unlock_during_wrong_pin_rejected(self):
        report = good_report()
        report["steps"][5]["locked"] = False
        ok, _ = gate.judge(report)
        self.assertFalse(ok)

    def test_no_retry_prompt_rejected(self):
        report = good_report()
        first = True
        filtered = []
        for row in report["trace"]:
            if row.get("service") == "smartcard" and row.get("event") == "query":
                if first:
                    first = False
                    filtered.append(row)
                continue
            filtered.append(row)
        report["trace"] = filtered
        ok, _ = gate.judge(report)
        self.assertFalse(ok)

    def test_unrestored_stop_rejected(self):
        report = good_report()
        report["stop"] = {"restored": False, "errors": ["sssd still running"]}
        ok, _ = gate.judge(report)
        self.assertFalse(ok)

    def test_runtime_error_and_malformed_trace_rejected(self):
        report = good_report()
        report["error"] = "RuntimeError: lock failed"
        ok, detail = gate.judge(report)
        self.assertFalse(ok)
        self.assertIn("RuntimeError: lock failed", detail)

        report = good_report()
        report["trace"].append({"kind": "malformed", "service": "gdm-smartcard"})
        ok, detail = gate.judge(report)
        self.assertFalse(ok)
        self.assertIn("malformed", detail)


class RunaTrace(unittest.TestCase):
    LINES = [line.replace("tuna-shell-gtk:", "runa-tuna:") for line in GOOD_TRACE]

    def test_judges_runas_trace_lines(self):
        report = good_report()
        report["trace"] = gate.conversation(self.LINES, "runa-tuna")
        ok, detail = gate.judge(report)
        self.assertTrue(ok, detail)

    def test_the_other_shells_lines_are_not_evidence(self):
        report = good_report()
        report["trace"] = gate.conversation(self.LINES)
        ok, detail = gate.judge(report)
        self.assertFalse(ok)
        self.assertIn("Smartcard was not selected", detail)


    def test_the_serial_reader_keeps_runas_lines_apart_from_the_compositors(self):
        lane = runpy.run_path(str(ROOT / "scripts/tuna-vm-lane"), run_name="tuna_vm_lane")
        serial = "".join(f"[ 1.0] gdm-wayland-session[42]: {line}\n" for line in self.LINES)
        self.assertEqual(lane["session_records"](serial), self.LINES)


class EmulatedCardCreation(unittest.TestCase):
    def test_creates_three_certs_in_nss_db_with_only_one_client_auth(self):
        calls = []

        def fake_run(argv, **kwargs):
            calls.append(list(argv))
            for idx, tok in enumerate(argv):
                if tok == "-out" and idx + 1 < len(argv) and argv[idx + 1].endswith("ca.pem"):
                    pathlib.Path(argv[idx + 1]).write_text(
                        "-----BEGIN CERTIFICATE-----\nTESTCA\n-----END CERTIFICATE-----\n"
                    )
            out = "tuna-test\nu,u,u\nsigning-unused\nu,u,u\nencryption-unused\nu,u,u\n"
            return subprocess.CompletedProcess(argv, 0, stdout=out, stderr="")

        with tempfile.TemporaryDirectory() as tmp:
            with patch.object(gate.subprocess, "run", side_effect=fake_run):
                card = gate.create_emulated_card(tmp)
            self.assertEqual(card["cert1"], "tuna-test")
            self.assertEqual(card["cert2"], "signing-unused")
            self.assertEqual(card["cert3"], "encryption-unused")
            self.assertEqual(card["pin"], gate.CARD_PIN)
            self.assertNotEqual(card["pin"], gate.WRONG_PIN)
            self.assertNotEqual(card["pin"], "tuna")
            self.assertIn("-----BEGIN CERTIFICATE-----", card["ca_pem"])
            self.assertEqual(os.stat(pathlib.Path(tmp) / "pin.txt").st_mode & 0o777, 0o600)
            req_cmds = [c for c in calls if len(c) >= 2 and c[:2] == ["openssl", "req"]]
            self.assertGreaterEqual(len(req_cmds), 4)
            # Only cert1 / tuna-test carries clientAuth.
            x509_cmds = [" ".join(c) for c in calls if len(c) >= 2 and c[:2] == ["openssl", "x509"]]
            self.assertEqual(len(x509_cmds), 3)
            self.assertEqual(sum("clientAuth" in pathlib.Path(c.split("-extfile ")[1].split()[0]).read_text()
                                 for c in x509_cmds if "-extfile " in c), 1)
            certutil_n = [c for c in calls if c[:2] == ["certutil", "-N"]]
            self.assertEqual(len(certutil_n), 1)
            pk12_cmds = [c for c in calls if c[0] == "pk12util"]
            self.assertEqual(len(pk12_cmds), 3)


class QemuCardDevices(unittest.TestCase):
    def test_reader_sits_on_its_own_uhci_controller_not_xhci(self):
        # QEMU's usb-ccid queues a zero-length packet after a 64-byte response.
        # Only a controller that reads 64 bytes at a time consumes it; on xHCI
        # it answered the next command and pcscd lost the card (run 52624494469).
        args = gate.qemu_card_args({"db_dir": "/tmp/db", "cert1": "a", "cert2": "b", "cert3": "c"})
        self.assertEqual(args, [
            "-device", "piix3-usb-uhci,id=tuna-ccid-uhci",
            "-device", "usb-ccid,bus=tuna-ccid-uhci.0",
            "-device", "ccid-card-emulated,backend=certificates,db=sql:/tmp/db,cert1=a,cert2=b,cert3=c",
        ])


class Scripted(unittest.TestCase):
    """A session that answers the gate's keys with the shell's and the compositor's trace."""

    class FakeQmp:
        def __init__(self, drive):
            self.drive = drive
            self.sent = []

        def keys(self, *keys):
            self.sent.append(("keys", keys))
            if keys == ("meta_l", "l"):
                self.drive.locked = True
            elif keys == ("esc",) and self.drive.locked:
                self.drive.rows.extend([
                    'tuna-compositor: lock conversation {"event": "begin", "service": "password", "backend": "gdm"}',
                    'tuna-compositor: lock conversation {"event": "query", "service": "password", "sequence": 1, "secret": true}',
                ])
            elif keys == ("spc",) and sum(1 for k in self.sent if k == ("keys", ("spc",))) == 2:
                tabs = sum(1 for k in self.sent if k == ("keys", ("tab",)))
                if tabs != 4:
                    return
                self.select()
            elif keys == ("ret",):
                if self.drive.last_text == gate.WRONG_PIN:
                    self.drive.rows.extend([
                        'tuna-compositor: lock conversation {"event": "info", "service": "smartcard", "text": "Authentication failure"}',
                        'tuna-compositor: lock conversation {"event": "retired", "service": "smartcard", "authenticated": false, "canceled": false}',
                        'tuna-compositor: lock conversation {"event": "begin", "service": "smartcard", "backend": "gdm"}',
                        'tuna-compositor: lock conversation {"event": "query", "service": "smartcard", "sequence": 1, "secret": true}',
                        f"{self.drive.shell}: lock auth query service=smartcard step=1 secret=true question=PIN for tuna-test",
                    ])
                elif self.drive.last_text == gate.CARD_PIN and not self.drive.fail_correct_pin:
                    self.drive.locked = False
                    self.drive.rows.append(
                        'tuna-compositor: lock conversation {"event": "retired", "service": "smartcard", "authenticated": true, "canceled": false}'
                    )

        def select(self):
            question = gate.INSERT_CARD if self.drive.insert_card_prompt else "PIN for tuna-test"
            self.drive.rows.extend([
                f"{self.drive.shell}: lock auth select service=smartcard",
                'tuna-compositor: lock conversation {"event": "retired", "service": "password", "authenticated": false, "canceled": true}',
                'tuna-compositor: lock conversation {"event": "begin", "service": "smartcard", "backend": "gdm"}',
                'tuna-compositor: lock verification backend {"service": "gdm-smartcard", "backend": "gdm"}',
                'tuna-compositor: lock conversation {"event": "query", "service": "smartcard", "sequence": 1, "secret": true}',
            ])
            asked_line = f"{self.drive.shell}: lock auth query service=smartcard step=1 secret=true question={question}"
            if self.drive.delay_asked_polls:
                self.drive.pending_asked.append((self.drive.delay_asked_polls, asked_line))
            else:
                self.drive.rows.append(asked_line)

        def type_text(self, text):
            self.drive.last_text = text
            self.sent.append(("type_text", text))

    class FakeAgent:
        def __init__(self, drive):
            self.drive = drive
            self.calls = []

        def run(self, action, *args):
            self.calls.append((action, args))
            if action == "smartcard-unlock-start":
                return good_report()["start"]
            if action == "smartcard-unlock-stop":
                return {"restored": True, "errors": []}
            if action == "inventory":
                remaining = []
                for polls, line in self.drive.pending_asked:
                    if polls <= 1:
                        self.drive.rows.append(line)
                    else:
                        remaining.append((polls - 1, line))
                self.drive.pending_asked = remaining
                return {"state": {"locked": self.drive.locked}}
            raise AssertionError(f"unexpected action {action}")

class Drive(Scripted):
    def _run_drive(self, *, fail_correct_pin=False, insert_card_prompt=False, delay_asked_polls=0, shell="tuna-shell-gtk",
                   gate_name=None, by_name=False):
        self.shell = shell
        self.locked = False
        self.last_text = None
        self.fail_correct_pin = fail_correct_pin
        self.insert_card_prompt = insert_card_prompt
        self.delay_asked_polls = delay_asked_polls
        self.pending_asked = []
        self.rows = []
        clock = [0.0]

        def advance(seconds):
            clock[0] += seconds

        records = []
        pw_calls = []

        def pw_unlock():
            pw_calls.append("pw")
            self.locked = False

        with tempfile.TemporaryDirectory() as tmp:
            qmp = self.FakeQmp(self)
            agent = self.FakeAgent(self)
            options = {}
            if gate_name:
                options = {"gate": gate_name, "shell": shell}
            if by_name:
                options["choose"] = qmp.select
            card = {
                "db_dir": tmp,
                "cert1": "tuna-test",
                "cert2": "signing-unused",
                "cert3": "encryption-unused",
                "ca_pem": "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----\n",
                "pin": gate.CARD_PIN,
            }
            with patch.object(gate.time, "sleep", side_effect=advance), \
                 patch.object(gate.time, "monotonic", side_effect=lambda: clock[0]):
                gate.run(
                    qmp,
                    agent,
                    tmp,
                    lambda g, ok, detail: records.append((g, ok, detail)),
                    lambda: len(self.rows),
                    lambda mark: self.rows[mark:],
                    pw_unlock,
                    card,
                    **options,
                )
            artifact = json.loads((pathlib.Path(tmp) / "lock-smartcard-unlock.json").read_text())
        return records, pw_calls, qmp, agent, card, artifact

    def test_drive_wrong_then_correct_pin_unlocks_without_password(self):
        records, pw_calls, qmp, agent, card, artifact = self._run_drive()
        self.assertEqual(len(records), 1)
        self.assertEqual(records[0][0], gate.GATE)
        self.assertTrue(records[0][1], records[0][2])
        self.assertEqual(pw_calls, [])
        self.assertIn(("keys", ("meta_l", "l")), qmp.sent)
        self.assertNotIn(("keys", ("super_l",)), qmp.sent)
        self.assertEqual(sum(1 for item in qmp.sent if item == ("keys", ("tab",))), 4)
        typed = [item[1] for item in qmp.sent if item[0] == "type_text"]
        self.assertEqual(typed, [gate.WRONG_PIN, gate.CARD_PIN])
        self.assertEqual(agent.calls[0][0], "smartcard-unlock-start")
        self.assertEqual(
            base64.b64decode(agent.calls[0][1][0]).decode(),
            card["ca_pem"],
        )
        self.assertEqual(agent.calls[-1][0], "smartcard-unlock-stop")
        self.assertNotIn(gate.CARD_PIN, json.dumps(artifact))
        self.assertEqual(artifact["start"]["tested_package"], "tuna-desktop 1.0.0beta.5-1")

    def test_drive_runa_chooses_by_name_and_reports_its_own_gate(self):
        name = "V-RUNA-LOCK-SMARTCARD-UNLOCK"
        records, pw_calls, qmp, _agent, _card, artifact = self._run_drive(
            shell="runa-tuna", gate_name=name, by_name=True)
        self.assertEqual([(g, ok) for g, ok, _ in records], [(name, True)], records[0][2])
        self.assertEqual(artifact["gate"], name)
        self.assertEqual(pw_calls, [])
        # No Tab path: the menu's rows are chosen by their names.
        self.assertEqual([item for item in qmp.sent if item == ("keys", ("tab",))], [])

    def test_drive_falls_back_to_password_cleanup_if_still_locked(self):
        records, pw_calls, _qmp, agent, _card, _artifact = self._run_drive(fail_correct_pin=True)
        self.assertFalse(records[0][1])
        self.assertEqual(pw_calls, ["pw"])
        self.assertEqual(agent.calls[-1][0], "smartcard-unlock-stop")

    def test_drive_rejects_insert_card_prompt_before_typing_pin(self):
        records, pw_calls, qmp, agent, _card, _artifact = self._run_drive(insert_card_prompt=True)
        self.assertFalse(records[0][1])
        self.assertIn("emulated card not recognized", records[0][2])
        self.assertEqual([item for item in qmp.sent if item[0] == "type_text"], [])
        self.assertEqual(pw_calls, ["pw"])
        self.assertEqual(agent.calls[-1][0], "smartcard-unlock-stop")

    def test_drive_waits_for_shell_asked_row_before_checking_insert_card(self):
        records, pw_calls, qmp, agent, _card, _artifact = self._run_drive(
            insert_card_prompt=True,
            delay_asked_polls=2,
        )
        self.assertFalse(records[0][1])
        self.assertIn("emulated card not recognized", records[0][2])
        self.assertEqual([item for item in qmp.sent if item[0] == "type_text"], [])
        self.assertEqual(pw_calls, ["pw"])
        self.assertEqual(agent.calls[-1][0], "smartcard-unlock-stop")


class RunaDriveFailures(Scripted):
    """`runa/vm/drive`'s own smartcard() and Failed, which the gate does not know."""

    def _fail(self, *, choose_fails=False):
        self.shell, self.locked, self.last_text = "runa-tuna", False, None
        self.fail_correct_pin, self.insert_card_prompt = True, False
        self.delay_asked_polls, self.pending_asked, self.rows = 0, [], []
        tree = ast.parse((ROOT / "runa/vm/drive").read_text())
        nodes = [node for node in tree.body if getattr(node, "name", None) in ("Failed", "smartcard")]
        scope = {}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), "drive", "exec"), scope)
        failed, clock = scope["Failed"], [0.0]
        qmp, agent = self.FakeQmp(self), self.FakeAgent(self)
        unlocks = []

        def press(name):
            if choose_fails:
                raise failed(f"not within 20 s: a control is called {name}")
            if name == "Smartcard":
                qmp.select()

        def unlock():
            unlocks.append([item[1] for item in qmp.sent[-2:]])
            raise failed("not within 25 s: the password unlocks")

        def advance(seconds):
            clock[0] += seconds

        with tempfile.TemporaryDirectory() as tmp, \
             patch.object(gate.time, "sleep", side_effect=advance), \
             patch.object(gate.time, "monotonic", side_effect=lambda: clock[0]):
            scope.update(
                qmp=qmp, out=tmp, serial=None, unlock=unlock, time=gate.time,
                guest=SimpleNamespace(agent=agent, press=press),
                lane=SimpleNamespace(complete_serial=lambda _: self.rows, session_records=list),
                card={"ca_pem": "TEST", "pin": gate.CARD_PIN},
                SMARTCARD_STEPS={scope["smartcard"]: "V-RUNA-LOCK-SMARTCARD-UNLOCK"},
            )
            with self.assertRaises(failed) as raised:
                scope["smartcard"]()
            artifact = json.loads((pathlib.Path(tmp) / "lock-smartcard-unlock.json").read_text())
        self.assertEqual(agent.calls[-1][0], "smartcard-unlock-stop")
        self.assertEqual(artifact["stop"], {"restored": True, "errors": []})
        self.assertIn("the password unlocks", artifact["cleanup_errors"][0])
        # Off the smart-card question before the account password is typed.
        self.assertEqual(unlocks, [[("esc",), ("esc",)]])
        return str(raised.exception), artifact

    def test_a_failed_password_cleanup_keeps_the_evidence_and_the_reason(self):
        said, artifact = self._fail()
        self.assertIn("stayed locked after entering the correct card PIN", artifact["error"])
        self.assertIn("stayed locked after entering the correct card PIN", said)

    def test_a_control_that_cannot_be_pressed_is_recorded_as_the_reason(self):
        said, artifact = self._fail(choose_fails=True)
        self.assertIn("a control is called Login Options", artifact["error"])
        self.assertIn("a control is called Login Options", said)


class GuestHelpers(unittest.TestCase):
    NAMES = (
        "smartcard_missing_modules",
        "smartcard_unlock_diagnostics",
        "smartcard_unlock_start",
        "smartcard_unlock_stop",
    )

    def load_scope(self, commands):
        source = (ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle").read_text()
        tree = ast.parse(source)
        nodes = {node.name: node for node in tree.body if isinstance(node, ast.FunctionDef)}
        scope = {
            "base64": base64,
            "hashlib": __import__("hashlib"),
            "json": json,
            "os": os,
            "pathlib": pathlib,
            "subprocess": subprocess,
            "SMARTCARD_SERVICE": "gdm-smartcard",
            "SMARTCARD_KEY": "/org/gnome/login-screen/enable-smartcard-authentication",
            "PAM_MODULE_DIR": pathlib.Path("/tmp/unused-pam-dir"),
            "call": lambda *argv, **kwargs: commands.call(*argv, **kwargs),
            "pam_service_file": lambda name: commands.pam_file,
            "pam_stack_modules": lambda name: [("auth", "pam_sss.so")],
        }
        for name in self.NAMES:
            exec(compile(ast.Module(body=[nodes[name]], type_ignores=[]), "tuna-vm-lifecycle", "exec"), scope)
        return scope

    def test_guest_start_and_stop_configures_real_sssd_certmap_and_restores(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            sssd_dir = root / "etc/sssd"
            conf_d = sssd_dir / "conf.d"
            pki_dir = sssd_dir / "pki"
            tuna_vm_dir = root / "usr/share/tuna-vm"
            tuna_vm_dir.mkdir(parents=True)
            (tuna_vm_dir / "shipped-package.txt").write_text("tuna-desktop 1.0.0beta.4-1\n")
            (tuna_vm_dir / "tested-package.txt").write_text("tuna-desktop 1.0.0beta.5-1\n")
            pam_path = root / "etc/pam.d/gdm-smartcard"
            pam_path.parent.mkdir(parents=True)
            pam_path.write_text("auth requisite pam_sss.so require_cert_auth allow_missing_name\n")

            class Commands:
                def __init__(self):
                    self.pam_file = pam_path
                    self.sssd_active = False
                    self.dconf_val = "false\n"
                    self.called = []

                def call(self, *argv, **kwargs):
                    self.called.append(argv)
                    if argv == ("pacman", "-Qqo", str(pam_path)):
                        return "gdm"
                    if argv[:2] == ("pacman", "-Q") and len(argv) == 3:
                        return {
                            "sssd": "sssd 2.13.3-1",
                            "opensc": "opensc 0.27.1-3",
                            "pcsclite": "pcsclite 2.5.5-1",
                            "ccid": "ccid 1.8.4-1",
                            "gdm": "gdm 51.2-1",
                        }[argv[2]]
                    if argv == ("systemctl", "is-enabled", "pcscd.socket"):
                        return "enabled"
                    if argv == ("systemctl", "is-active", "pcscd.socket"):
                        return "active"
                    if argv == ("systemctl", "is-active", "sssd.service"):
                        return "active" if self.sssd_active else "inactive"
                    if argv == ("systemctl", "restart", "sssd.service"):
                        self.sssd_active = True
                        return ""
                    if argv == ("systemctl", "stop", "sssd.service"):
                        self.sssd_active = False
                        return ""
                    if argv[:2] == ("dconf", "read"):
                        return self.dconf_val
                    if argv[:2] == ("dconf", "write"):
                        self.dconf_val = argv[3].rstrip("\n") + "\n"
                        return ""
                    if argv[:2] == ("dconf", "reset"):
                        self.dconf_val = ""
                        return ""
                    if argv[:2] == ("gsettings", "get"):
                        return self.dconf_val.strip()
                    if argv == ("opensc-tool", "-l"):
                        return "0    Virtual PCD 00 00"
                    return ""

            pam_dir = root / "usr/lib/security"
            pam_dir.mkdir(parents=True)
            (pam_dir / "pam_sss.so").write_text("")
            commands = Commands()
            scope = self.load_scope(commands)
            scope["PAM_MODULE_DIR"] = pam_dir
            scope["SSSD_CONFIG"] = sssd_dir
            scope["SSSD_UNLOCK_STATE"] = root / "run/tuna-vm-smartcard-unlock.json"
            scope["SSSD_UNLOCK_STATE"].parent.mkdir(parents=True, exist_ok=True)
            scope["SSSD_UNLOCK_CONF"] = sssd_dir / "sssd.conf"
            scope["SSSD_CA_DB"] = pki_dir / "sssd_auth_ca_db.pem"
            scope["TUNA_VM_DIR"] = tuna_vm_dir
            log_dir = root / "var/log/sssd"
            log_dir.mkdir(parents=True)
            scope["SSSD_LOG_DIR"] = log_dir
            scope["SSSD_LOG_TAIL"] = 64
            opensc_conf = root / "etc/opensc.conf"
            shipped_opensc = "app default {\n}\n"
            opensc_conf.write_text(shipped_opensc)
            scope["OPENSC_CONF"] = opensc_conf

            ca_pem = "-----BEGIN CERTIFICATE-----\nFAKECERT\n-----END CERTIFICATE-----\n"
            ca_b64 = base64.b64encode(ca_pem.encode()).decode()
            started = scope["smartcard_unlock_start"](ca_b64)
            self.assertEqual(started["shipped_package"], "tuna-desktop 1.0.0beta.4-1")
            self.assertEqual(started["tested_package"], "tuna-desktop 1.0.0beta.5-1")
            self.assertTrue(started["sssd_service"]["active"])
            self.assertTrue(started["enabled"])
            conf_text = (sssd_dir / "sssd.conf").read_text()
            self.assertIn("pam_cert_auth = True", conf_text)
            self.assertIn("local_auth_policy = enable:smartcard", conf_text)
            self.assertIn("[certmap/shadowutils/tuna-test]", conf_text)
            self.assertIn("matchrule = KRB5:&&<EKU>clientAuth<SUBJECT>^CN=tuna-test$", conf_text)
            self.assertIn("maprule = LDAPU1:({subject_dn_component.CN})", conf_text)
            self.assertIn("proxy_lib_name = files", conf_text)
            self.assertEqual((pki_dir / "sssd_auth_ca_db.pem").read_text(), ca_pem)
            # QEMU's reader advertises a PIN pad it cannot run: with it on,
            # sssd asks no PIN and C_Login fails (run 52674836701).
            self.assertRegex(opensc_conf.read_text(), r"reader_driver pcsc \{\s*enable_pinpad = false;")
            self.assertEqual(opensc_conf.stat().st_mode & 0o777, 0o644)
            # Without debug_level, sssd and p11_child do not say why they
            # found no usable card.
            for section in ("sssd", "pam", "domain/shadowutils"):
                self.assertIn(f"[{section}]\ndebug_level = 9\n", conf_text)
            (log_dir / "p11_child.log").write_text("x" * 200 + "no certificate found\n")

            stopped = scope["smartcard_unlock_stop"]()
            self.assertEqual((stopped["restored"], stopped["errors"]), (True, []))
            logs = stopped["diagnostics"]["logs"]
            self.assertEqual(len(logs["p11_child.log"]), 64)
            self.assertTrue(logs["p11_child.log"].endswith("no certificate found\n"))
            self.assertTrue(logs["sssd_pam.log"].startswith("unreadable: FileNotFoundError"))
            # Read before the CA database is removed.
            access = stopped["diagnostics"]["access"]
            self.assertRegex(access[str(pki_dir / "sssd_auth_ca_db.pem")], r"^644 \d+:\d+$")
            self.assertFalse((sssd_dir / "sssd.conf").exists())
            self.assertFalse((pki_dir / "sssd_auth_ca_db.pem").exists())
            self.assertFalse(commands.sssd_active)
            self.assertEqual(opensc_conf.read_text(), shipped_opensc)

            # An image with no opensc.conf is left without one.
            opensc_conf.unlink()
            scope["smartcard_unlock_start"](ca_b64)
            self.assertTrue(opensc_conf.exists())
            self.assertEqual(scope["smartcard_unlock_stop"]()["errors"], [])
            self.assertFalse(opensc_conf.exists())

            conf_d.mkdir(parents=True, exist_ok=True)
            (conf_d / "existing.conf").write_text("[sssd]\n")
            with self.assertRaises(RuntimeError):
                scope["smartcard_unlock_start"](ca_b64)


class ContainerfileAndLaneContract(unittest.TestCase):
    def test_containerfile_smartcard_pins_digest_upgrades_only_tuna_desktop_and_preserves_stack(self):
        cf = (ROOT / "packaging/marlin/vm-lane/Containerfile.smartcard").read_text()
        self.assertIn(
            "FROM ghcr.io/tuna-os/marlin@sha256:29a62068724c87d5c8bcbe54a3058d26a0b0c7dec5c6f020970ebbfda25b85fd",
            cf,
        )
        self.assertNotIn("pacman -Syu", cf)
        self.assertIn("shipped-package.txt", cf)
        self.assertIn("tested-package.txt", cf)
        self.assertIn("pacman -U --noconfirm", cf)
        for pkg in ("sssd", "opensc", "pcsclite", "ccid", "gdm"):
            self.assertIn(pkg, cf)
        self.assertIn("/etc/pam.d/gdm-smartcard", cf)
        self.assertIn("pcscd.socket", cf)
        self.assertIn("serial-getty@ttyS0.service", cf)

    def test_containerfile_smartcard_hashes_only_binaries_the_package_installs(self):
        cf = (ROOT / "packaging/marlin/vm-lane/Containerfile.smartcard").read_text()
        pkgbuild = (ROOT / "packaging/arch/PKGBUILD").read_text()
        package = pkgbuild.split("\npackage() {", 1)[1]
        installed = set(re.findall(r'"\$pkgdir/usr/bin/([\w-]+)"', package))
        for names in re.findall(r"for bin in ([\w -]+); do", package):
            installed.update(names.split())
        hashed = set(re.findall(r"/usr/bin/(tuna-[\w-]+)", cf))
        self.assertTrue(hashed)
        self.assertEqual(hashed - installed, set())

    def test_containerfile_smartcard_records_the_session_binary_in_the_payload(self):
        cf = (ROOT / "packaging/marlin/vm-lane/Containerfile.smartcard").read_text()
        receipt = re.search(r"&& sha256sum ((?:(?!&&).)*?)> /usr/share/tuna-vm/shipped-payload\.sha256", cf, re.S)
        self.assertIn("/usr/bin/tuna-session", receipt.group(1).split())

    def test_lane_wires_smartcard_unlock_profile_and_qemuccid(self):
        lane = (ROOT / "scripts/tuna-vm-lane").read_text()
        self.assertIn("smartcard-unlock", lane)
        self.assertIn("qemu_card_args(smartcard)", lane)
        self.assertIn("vm_lock_smartcard_unlock", lane)
        # V-LOCK-SMARTCARD-UNCONFIGURED stays in lifecycle as the separate fail-closed test.
        unconfigured = (ROOT / "scripts/lib/vm_lock_smartcard.py").read_text()
        self.assertIn('GATE = "V-LOCK-SMARTCARD-UNCONFIGURED"', unconfigured)
        self.assertIn("from vm_lock_smartcard import run as prove_lock_smartcard", lane)

    def test_runa_fixture_starts_the_packages_own_shell(self):
        cf = (ROOT / "runa/vm/Containerfile.smartcard").read_text()
        self.assertIn("rm -f /usr/lib/environment.d/90-tuna-vm-shell.conf", cf)
        self.assertNotIn("TUNA_SHELL_BIN=", cf)
        self.assertIn("runa/vm/guest /usr/libexec/runa-vm", cf)

    def test_ci_runs_the_runa_leg_and_the_ledger_reads_it(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertIn("-f runa/vm/Containerfile.smartcard", ci)
        self.assertIn("runa/vm/drive --smartcard /mnt/vm/disk.raw vm-lane-artifacts", ci)
        self.assertIn("--assertions ledger-in/marlin-vm-smartcard-runa/assertions.txt", ci)
        self.assertIn('"V-RUNA-LOCK-SMARTCARD-UNLOCK"', (ROOT / "runa/vm/drive").read_text())


if __name__ == "__main__":
    unittest.main()
