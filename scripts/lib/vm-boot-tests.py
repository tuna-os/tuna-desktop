#!/usr/bin/env python3
"""Protect the shared boot API used by the independent performance lane."""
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

class CoreNativeRouting(unittest.TestCase):
    """Host routing regressions only, never original-app native qualification."""

    def test_disposable_disk_is_blank_removable_and_never_reused(self):
        nonce = "123456789abcdef0" * 2
        with tempfile.TemporaryDirectory() as scratch, \
                patch.object(lane.os.path, "exists", return_value=True), \
                patch.object(lane.os, "access", return_value=True), \
                patch.object(lane.subprocess, "Popen") as spawn:
            lane.boot("original.raw", scratch, scratch, 30, True, core_nonce=nonce)
            disk = Path(scratch) / "core-apps-disposable.raw"
            self.assertEqual(disk.stat().st_size, 512 * 1024 * 1024)
            with disk.open("rb") as stream:
                self.assertEqual(stream.read(4096), bytes(4096))
                stream.seek(-4096, os.SEEK_END)
                self.assertEqual(stream.read(), bytes(4096))
            command = spawn.call_args.args[0]
            storage = [value for value in command if value.startswith("usb-storage,")]
            self.assertEqual(storage, ["usb-storage,drive=core-apps-disposable,removable=on,serial=TC397-" + nonce[:14]])
            self.assertIn("file=original.raw,format=raw,if=virtio,cache=unsafe", command)
            with self.assertRaises(FileExistsError):
                lane.boot("original.raw", scratch, scratch, 30, True, core_nonce=nonce)
            self.assertEqual(spawn.call_count, 1)

    def test_native_profile_rejects_waivers_before_boot(self):
        import sys
        base = ["tuna-vm-lane", "--profile", "core-apps", "--core-leg", "basic", "--disk", "original.raw",
                "--require-kvm", "--strip-image", "receipt.json"]
        variants = [base[:-2], [arg for arg in base if arg != "--require-kvm"]]
        variants += [base + flags for flags in (
            ["--tour"], ["--boots", "5"], ["--fresh-accounts"], ["--published"],
            ["--soak", "30"], ["--strip-edge"])]
        # A Core boot without its leg, an undeclared leg, and a leg on another
        # profile are refused: no boot may claim the whole matrix or none of it.
        variants += [base[:3] + base[5:], base[:4] + ["everything"] + base[5:],
                     ["tuna-vm-lane", "--core-leg", "basic", "--disk", "original.raw"]]
        # The leg's lane and strict qualification receipt are the lane's own,
        # never caller metadata.
        variants += [base + ["--meta", key + "=x"] for key in (
            "lane", "qualification_mode", "acquisition", "waived_assertions",
            "skipped_assertions", "assertions")]
        for argv in variants:
            with self.subTest(argv=argv), patch.object(sys, "argv", argv), \
                    patch.object(lane, "boot") as boot, \
                    patch("sys.stderr", io.StringIO()), self.assertRaises(SystemExit) as error:
                lane.main()
            self.assertEqual(error.exception.code, 2)
            boot.assert_not_called()

    def test_missing_core_execution_fails_and_is_retained(self):
        import sys
        with tempfile.TemporaryDirectory() as out:
            receipt = Path(out) / "image.json"
            receipt.write_text(json.dumps({"commit": "a" * 40, "capture_commit": "a" * 40,
                                          "image_id": "sha256:" + "b" * 64,
                                          "base_image": "base@sha256:" + "c" * 64}))
            argv = ["tuna-vm-lane", "--profile", "core-apps", "--core-leg", "web", "--disk", "original.raw",
                    "--out", out, "--require-kvm", "--strip-image", str(receipt)]
            argv += sum((["--meta", key + "=" + value] for key, value in
                         (("commit", "a" * 40), ("test_image_id", "sha256:" + "b" * 64),
                          ("base_image", "base@sha256:" + "c" * 64))), [])
            vm = unittest.mock.Mock()
            with patch.object(sys, "argv", argv), \
                    patch.object(lane, "boot", return_value=(vm, "qmp", "serial", True, "qga")), \
                    patch.object(lane.baseline, "Qmp"), \
                    patch.object(lane, "gdm_login", return_value=False), \
                    patch.object(lane, "read_text", return_value=""), \
                    patch.object(lane.subprocess, "run", return_value=SimpleNamespace(stdout="QEMU test\n")), \
                    patch("sys.stderr", io.StringIO()) as stderr, \
                    self.assertRaisesRegex(SystemExit, "V-CORE-APPS-LEG") as stopped:
                lane.main()
            # The job log ends with each failure's reason, and the boot time is
            # not presented as the time of the failure (#2140).
            self.assertIn("V-CORE-APPS-LEG FAIL: native Core leg web: original native session never admitted",
                          stderr.getvalue())
            self.assertIn("(session not up; boot limit 900s)", str(stopped.exception))
            manifest = json.loads((Path(out) / "manifest.json").read_text())
            self.assertFalse(manifest["assertions"]["V-CORE-APPS-LEG"]["pass"])
            self.assertNotIn("V-CORE-APPS", manifest["assertions"])
            self.assertEqual(manifest["lane"], "native-core-apps-web")
            self.assertEqual({key: manifest[key] for key in lane.qualification_receipt()},
                             lane.qualification_receipt())
            # The failed leg still leaves the receipt the join reads, bound to
            # the admitted identity and naming no completed application.
            leg = json.loads((Path(out) / "core-apps-leg.json").read_text())
            self.assertEqual((leg["leg"], leg["passed"], leg["completed_apps"], leg["assigned_apps"]),
                             ("web", False, [], None))
            self.assertEqual(leg["identity"]["commit"], "a" * 40)
            self.assertEqual(leg["identity"]["image_id"], "sha256:" + "b" * 64)
            self.assertEqual(leg["automatic_timezone"], {"required": True, "qualified": None})
            self.assertFalse(leg["assertions"]["V-CORE-APPS-LEG"])


    def test_root_dispatch_rejects_unowned_request_with_sanitized_core_error(self):
        import contextlib
        import sys
        root = Path(__file__).resolve().parents[2]
        source = root / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        main = next(node for node in ast.parse(source.read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "main")
        guest_source = root / "packaging/marlin/vm-lane/core-apps/guest.py"
        spec = importlib.util.spec_from_file_location("core_routing_guest", guest_source)
        guest = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(guest)
        scope = {"sys": sys, "os": SimpleNamespace(geteuid=lambda: 0), "json": json,
                 "OWNER": SimpleNamespace(pw_uid=1000), "STATE": "/not-read",
                 "inventory": lambda: self.fail("unowned request reached native session")}
        exec(compile(ast.Module(body=[main], type_ignores=[]), str(source), "exec"), scope)
        stream = io.StringIO()
        with patch.object(sys, "argv", ["probe", "core-apps", "desktop", "prepare",
                                      '{"private":"private argument"}']), \
                patch.dict(sys.modules, {"guest": guest}), contextlib.redirect_stdout(stream), \
                self.assertRaises(SystemExit) as error:
            scope["main"]()
        self.assertEqual(error.exception.code, 1)
        receipt = json.loads(stream.getvalue())
        self.assertEqual(set(receipt), {"core_apps_error"})
        self.assertTrue(lane.guest_agent.valid_core_apps_error(receipt["core_apps_error"]))
        self.assertEqual(receipt["core_apps_error"]["exception_type"], "KeyError")
        self.assertNotIn("private", stream.getvalue())



class FailureReport(unittest.TestCase):
    def test_every_failed_reason_is_one_bounded_line(self):
        results = {"V-NOPANIC": (False, "panicked at\n  src/main.rs" + " x" * 5000),
                   "V-PANEL": (True, "drawn"),
                   "V-COLOUR": (False, "no frame")}
        report = lane.failure_report(results)
        self.assertEqual(report[0], "tuna-vm-lane: V-COLOUR FAIL: no frame")
        self.assertTrue(report[1].startswith("tuna-vm-lane: V-NOPANIC FAIL: panicked at src/main.rs x"))
        self.assertEqual(len(report), 2)
        for line in report:
            self.assertNotIn("\n", line)
            self.assertLess(len(line), 2100)

    def test_each_failed_assertion_is_one_escaped_annotation(self):
        results = {"V-NOPANIC": (False, "50% done\r\n::error::x, y" + " x" * 5000),
                   "V-PANEL": (True, "drawn"),
                   "V:ODD,ID%": (False, "no frame")}
        lines = lane.failure_annotations(results)
        self.assertEqual(len(lines), 2)
        self.assertTrue(lines[0].startswith("::error title=V-NOPANIC::50%25 done ::error::x, y x"))
        self.assertEqual(lines[1], "::error title=V%3AODD%2CID%25::no frame")
        for line in lines:
            self.assertNotRegex(line, r"[\r\n]")
            self.assertLess(len(line), 2100)
        self.assertEqual(lane.failure_annotations({"V-PANEL": (True, "drawn")}), [])

    def test_annotations_go_to_stdout_only_under_github_actions(self):
        results = {"V-COLOUR": (False, "no frame"), "V-PANEL": (True, "drawn")}
        for value, stdout in (("true", "::error title=V-COLOUR::no frame\n"), ("false", ""), ("", ""), (None, "")):
            with self.subTest(value=value), patch.dict(os.environ), \
                    patch("sys.stdout", io.StringIO()) as out, patch("sys.stderr", io.StringIO()) as err:
                os.environ.pop("GITHUB_ACTIONS", None)
                if value is not None:
                    os.environ["GITHUB_ACTIONS"] = value
                lane.report_failures(results)
                self.assertEqual(out.getvalue(), stdout)
                self.assertEqual(err.getvalue(), "tuna-vm-lane: V-COLOUR FAIL: no frame\n")


class ReportOnlyVerdicts(unittest.TestCase):
    """The lane's last lines: report-only verdicts beside, never in, its result."""

    def setUp(self):
        import vm_shell_gates
        self.gates = vm_shell_gates.REPORT_ONLY_GATES
        self.verdicts = vm_shell_gates.VERDICTS
        self.verdicts.clear()
        self.addCleanup(self.verdicts.clear)

    def finish(self, results, *, tour=True, video="tour.webm", actions="true"):
        """(exit status, stdout lines, stderr) of the lane's ending."""
        status, before = None, dict(results)
        with patch.dict(os.environ, {"GITHUB_ACTIONS": actions}), \
                patch("sys.stdout", io.StringIO()) as out, patch("sys.stderr", io.StringIO()) as err:
            try:
                lane.finish(results, tour=tour, video=video, serial="", reached="session up after 9s", ok="up",
                            timeout=60)
            except SystemExit as stop:
                status = stop.code
        self.assertEqual(results, before)
        return status, out.getvalue().splitlines(), err.getvalue()

    def test_all_passing_verdicts_are_one_notice(self):
        self.verdicts.update({gate: (True, "heard") for gate in self.gates})
        status, out, _ = self.finish({"V-PANEL": (True, "drawn")})
        self.assertIsNone(status)
        lines = [f"{gate} (report-only): PASS heard" for gate in self.gates]
        self.assertEqual([line for line in out if "(report-only)" in line and not line.startswith("::")], lines)
        self.assertEqual([line for line in out if line.startswith("::")],
                         ["::notice title=Report-only sound gates::" + "%0A".join(lines)])

    def test_a_failed_verdict_is_an_error_that_leaves_the_status_alone(self):
        self.verdicts.update({gate: (True, "heard") for gate in self.gates})
        self.verdicts["V-SOUND-BALANCE"] = (False, "50% off\r\n::error::x" + " y" * 2000)
        status, out, _ = self.finish({"V-PANEL": (True, "drawn")})
        self.assertIsNone(status, "a report-only FAIL never fails the lane")
        annotation, = (line for line in out if line.startswith("::"))
        self.assertTrue(annotation.startswith("::error title=Report-only sound gates::"))
        self.assertIn("V-SOUND-BALANCE (report-only): FAIL 50%25 off ::error::x y", annotation)
        self.assertLess(len(annotation), 4000)

    def test_gates_that_never_ran_are_not_reached_on_a_failed_lane_too(self):
        status, out, err = self.finish({"V-PANEL": (False, "blank")})
        self.assertIn("FAILED V-PANEL", status)
        self.assertIn("V-PANEL FAIL: blank", err)
        self.assertEqual([line for line in out if not line.startswith("::")],
                         [f"{gate} (report-only): FAIL not reached" for gate in self.gates])
        self.assertTrue(out[-1].startswith("::error title=Report-only sound gates::"))

    def test_verdicts_change_no_status_and_belong_to_the_lifecycle_run_only(self):
        for passed in (True, False):
            self.verdicts.update({gate: (passed, "x") for gate in self.gates})
            with self.subTest(passed=passed):
                self.assertIsNone(self.finish({"V-PANEL": (True, "drawn")})[0])
                self.assertIn("video was not produced", self.finish({"V-PANEL": (True, "drawn")}, video=None)[0])
                self.assertIn("FAILED V-PANEL", self.finish({"V-PANEL": (False, "blank")})[0])
        _, out, _ = self.finish({"V-PANEL": (True, "drawn")}, tour=False)
        self.assertFalse([line for line in out if "report-only" in line.lower()])
        _, out, _ = self.finish({"V-PANEL": (True, "drawn")}, actions="false")
        self.assertFalse([line for line in out if line.startswith("::")])
        self.assertEqual(len([line for line in out if "(report-only)" in line]), len(self.gates))


class StrictPublishedQualification(unittest.TestCase):
    """Behavioral policy/receipt classification, not native guest qualification."""

    def test_published_changes_acquisition_not_assertion_policy(self):
        for published, acquisition in ((False, "source-built"), (True, "published")):
            with self.subTest(published=published):
                receipt = lane.qualification_receipt(published)
                self.assertEqual(receipt, {"acquisition": acquisition,
                                          "qualification_mode": "strict",
                                          "waived_assertions": [], "skipped_assertions": []})
                self.assertIs(lane.is_strict_published(receipt), published)

    def test_volume_requires_packaged_owner_and_exact_gnome_ceiling(self):
        for owner in (None, [":1.9", 7]):
            with self.subTest(owner=owner), self.assertRaises(RuntimeError):
                lane.amplified_ceiling({"ok": False, "owner": owner})
        handler, ceiling = lane.amplified_ceiling(
            {"ok": True, "owner": [":1.40", 4242]})
        self.assertEqual(handler, "gsd-media-keys")
        self.assertEqual(ceiling, 152.52227783203125)
        self.assertNotEqual(ceiling, 152.52)

    def receipts(self):
        boots = [{**lane.qualification_receipt(True),
                  "run_id": "40825026740", "harness_commit": "a" * 40,
                  "assertions": {"V-STRICT-PUBLISHED": {"pass": True, "detail": "policy"}},
                  "captured_utc": f"2026-10-31T00:0{index}:00Z"}
                 for index in range(5)]
        return {**lane.qualification_receipt(True),
                "requested_boots": 5, "boots": boots,
                "boot_results": [{"boot": index, "returncode": 0} for index in range(1, 6)]}

    def test_repeat_requires_all_five_actual_strict_classifications(self):
        receipt = self.receipts()
        final = receipt["boots"][-1]
        self.assertTrue(lane.strict_published_repeat(receipt, final))
        for index in range(5):
            for field, value in (("acquisition", "source-built"),
                                 ("waived_assertions", ["V-BRIGHTNESS-CONTRACT"]),
                                 ("skipped_assertions", ["V-LOCKED-HINT"]),
                                 ("qualification_mode", "published-compatibility")):
                with self.subTest(boot=index, field=field):
                    changed = json.loads(json.dumps(receipt))
                    changed["boots"][index][field] = value
                    self.assertFalse(lane.strict_published_repeat(changed, final))
        # An old all-pass receipt with no typed enforcement is never strict evidence.
        old = self.receipts()
        for boot in old["boots"]:
            for field in lane.qualification_receipt(True):
                del boot[field]
        self.assertFalse(lane.strict_published_repeat(old, old["boots"][-1]))

    def test_repeat_rejects_absent_truncated_failed_or_reindexed_receipts(self):
        original = self.receipts()
        for field, value in (("requested_boots", "5"), ("requested_boots", True),
                             ("requested_boots", 4), ("boots", original["boots"][:4]),
                             ("boot_results", []), ("qualification_mode", None)):
            with self.subTest(field=field, value=value):
                changed = {**original, field: value}
                self.assertFalse(lane.strict_published_repeat(changed, original["boots"][-1]))
        for field, value in (("boot", 0), ("boot", True), ("boot", "1"),
                             ("returncode", False), ("returncode", 1)):
            with self.subTest(field=field, value=value):
                changed = self.receipts()
                changed["boot_results"][0][field] = value
                self.assertFalse(lane.strict_published_repeat(changed, changed["boots"][-1]))
        self.assertFalse(lane.strict_published_repeat(None, original["boots"][-1]))
        self.assertFalse(lane.strict_published_repeat(original, {**original["boots"][-1],
                                                               "harness_commit": "b" * 40}))

    def test_mode_rejects_missing_or_inconsistent_waiver_fields(self):
        original = lane.qualification_receipt(True)
        for field in original:
            changed = dict(original)
            del changed[field]
            self.assertFalse(lane.is_strict_published(changed))
        for field, value in (("acquisition", True), ("qualification_mode", "compatibility"),
                             ("waived_assertions", False), ("skipped_assertions", None),
                             ("waived_assertions", ["V-BRIGHTNESS-CONTRACT"])):
            self.assertFalse(lane.is_strict_published({**original, field: value}))

    def test_clock_failures_stay_failures_under_strict_policy(self):
        mode = lane.qualification_receipt(True)
        records = []
        raw = {"assertions": ["G-DATETIME-CLOCK-TZ fail panel did not follow timezone",
                              "G-DATETIME-CLOCK-SET pass actual changed clock"]}
        with self.assertRaisesRegex(RuntimeError, "G-DATETIME-CLOCK-TZ"):
            lane.record_datetime_gates(raw, mode["acquisition"] == "published",
                                       lambda *row: records.append(row))
        self.assertEqual([(gate, passed) for gate, passed, _ in records],
                         [("G-DATETIME-CLOCK-TZ", False), ("G-DATETIME-CLOCK-SET", True)])

class DatetimePublishedQualification(unittest.TestCase):
    """Behavioral lane policy tests, not native Date & Time qualification."""

    FOLLOW = ("G-DATETIME-CLOCK-TZ", "G-DATETIME-CLOCK-SET")
    OTHER = ("G-DATETIME-NTP", "G-DATETIME-TZ", "G-DATETIME-TZ-REJECT",
             "G-DATETIME-RTC", "G-DATETIME-CLOCK", "G-DATETIME-MANUAL",
             "G-DATETIME-POLKIT", "G-DATETIME-NTP-ABSENT")

    def result(self, failures=(), version="1.0.0beta.1-1"):
        return {"evidence": {"desktop_package_version": version},
                "assertions": [f"{gate} {'fail' if gate in failures else 'pass'} raw-{gate}"
                               for gate in (*self.FOLLOW, *self.OTHER)]}

    def record(self, gate, passed, detail):
        self.records.append((gate, passed, detail))

    def setUp(self):
        self.records = []

    def test_failed_legacy_panel_clocks_are_recorded_false_and_raise(self):
        result = self.result(self.FOLLOW)
        with self.assertRaisesRegex(RuntimeError, ", ".join(self.FOLLOW)):
            lane.record_datetime_gates(result, True, self.record)
        self.assertEqual(len(self.records), 10)
        for gate, passed, detail in self.records:
            self.assertEqual(passed, gate not in self.FOLLOW)
            if gate in self.FOLLOW:
                self.assertIn("unqualified/unsupported", detail)
                self.assertIn(f"raw-{gate}", detail)
            else:
                self.assertEqual(detail, f"raw-{gate}")
        self.assertTrue(all(" fail " in line for line in result["assertions"][:2]))

    def test_current_build_failures_always_fail_even_with_old_rpm(self):
        for gate in self.FOLLOW:
            with self.subTest(gate=gate), self.assertRaisesRegex(RuntimeError, gate):
                lane.record_datetime_gates(self.result((gate,)), False, self.record)
            self.assertIn((gate, False, f"raw-{gate}"), self.records)

    def test_panel_failures_do_not_depend_on_package_metadata(self):
        for evidence in ({"desktop_package_version": "different-package"}, {}):
            with self.subTest(evidence=evidence):
                self.records = []
                result = self.result(self.FOLLOW)
                result["evidence"] = evidence
                with self.assertRaisesRegex(RuntimeError, ", ".join(self.FOLLOW)):
                    lane.record_datetime_gates(result, True, self.record)
                self.assertEqual([passed for _, passed, _ in self.records[:2]], [False, False])

    def test_unaffected_failures_remain_enforced_on_old_published(self):
        for gate in self.OTHER:
            with self.subTest(gate=gate), self.assertRaisesRegex(RuntimeError, gate):
                lane.record_datetime_gates(self.result((gate,)), True, self.record)
            self.assertIn((gate, False, f"raw-{gate}"), self.records)

    def test_valid_legacy_panel_clocks_preserve_actual_passes(self):
        lane.record_datetime_gates(self.result(), True, self.record)
        self.assertEqual(self.records, [(gate, True, f"raw-{gate}")
                                       for gate in (*self.FOLLOW, *self.OTHER)])

    def test_empty_assertions_still_fail(self):
        result = self.result()
        result["assertions"] = []
        with self.assertRaisesRegex(RuntimeError, "no assertions"):
            lane.record_datetime_gates(result, True, self.record)


class DatetimeGuestPackageReadback(unittest.TestCase):
    def test_native_package_readback_and_fail_closed_results(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helper = next(node for node in tree.body
                      if isinstance(node, ast.FunctionDef) and node.name == "desktop_package_version")
        for status, stdout, expected in (
                (0, "tuna-desktop 1.0.0beta.1-1\n", "1.0.0beta.1-1"),
                (0, "tuna-desktop 1.0.0beta.2-1\n", "1.0.0beta.2-1"),
                (1, "", None), (0, "", None),
                (0, "other 1.0.0beta.1-1\n", None),
                (0, "tuna-desktop 1.0.0beta.1-1 extra\n", None)):
            with self.subTest(status=status, stdout=stdout):
                run = unittest.mock.Mock(return_value=SimpleNamespace(
                    returncode=status, stdout=stdout))
                scope = {"subprocess": SimpleNamespace(run=run), "PACKAGE": "tuna-desktop"}
                exec(compile(ast.Module(body=[helper], type_ignores=[]), str(source), "exec"), scope)
                self.assertEqual(scope["desktop_package_version"](), expected)
                run.assert_called_once_with(["pacman", "-Q", "tuna-desktop"],
                                            capture_output=True, text=True, timeout=10)


class AudioAmplificationDiagnostics(unittest.TestCase):
    """Synthetic host-proof regressions; no native audio qualification."""
    SOURCE = Path(__file__).resolve().parents[1] / "tuna-vm-lane"

    # The amplified sink level V-AUDIO-AMPLIFICATION observed under gsd-media-keys
    # 51 (CI run 40825026740): gvc's PA_VOLUME_UI_MAX read back through wpctl.
    GSD_UI_MAX = 152.5222828677338
    # The published shell's native keys (CI run 40871680704): wpctl 1.5252.
    NATIVE_UI_MAX = 152.52074966249404
    GSD = {"ok": True, "owner": [":1.40", 4242]}
    UNOWNED = {"ok": False, "owner": None}

    def run_audio(self, *, change=None, dense=False, setup_error=False,
                  write_error=False, high=GSD_UI_MAX, media_keys=GSD):
        tree = ast.parse(self.SOURCE.read_text())
        lifecycle = next(node for node in tree.body
                         if isinstance(node, ast.FunctionDef) and node.name == "run_lifecycle")
        first = next(i for i, node in enumerate(lifecycle.body)
                     if isinstance(node, ast.Assign) and any(
                         isinstance(target, ast.Name) and target.id == "amplified_observations"
                         for target in node.targets))
        last = next(i for i in range(first, len(lifecycle.body))
                    if isinstance(lifecycle.body[i], ast.Try))
        block = ast.Module(body=lifecycle.body[first:last + 1], type_ignores=[])
        actions, keys, records, reset_receipts, sleeps = [], [], [], [], []
        now, case_index = 0.0, -1
        def monotonic():
            nonlocal now
            now += 0.01
            return now
        def sleep(seconds):
            nonlocal now
            sleeps.append(seconds)
            if not dense:
                now += seconds
        def value(percent, amplified):
            return {"percent": percent, "amplified": amplified, "muted": False,
                    "sink_id": 44, "sink_name": "alsa_output.test",
                    "private_extra": "never-copy-this"}
        with tempfile.TemporaryDirectory() as directory:
            diagnostic = Path(directory) / "audio-amplification-diagnostics.json"
            legacy = Path(directory) / "audio-amplification.json"
            def run(action):
                nonlocal case_index
                actions.append(action)
                if action == "audio-amplification-reset":
                    reset_receipts.append(json.loads(diagnostic.read_text()) if diagnostic.exists() else None)
                    return {}
                if action == "audio-amplification-read":
                    percent = (100.0, 104.0, high, 100.0)[case_index]
                    actual = value(percent, case_index in (1, 2))
                    if case_index == 3 and change:
                        actual.update(change)
                    return actual
                case_index += 1
                if setup_error and case_index == 3:
                    raise RuntimeError("private-exception-text")
                return {**value(150.0 if case_index == 2 else 98.0, case_index in (1, 2)),
                        "media_keys": media_keys}
            scope = {**vars(lane), "agent": SimpleNamespace(run=run),
                     "qmp": SimpleNamespace(keys=lambda key: keys.append(key)),
                     "evidence": directory,
                     "record": lambda *args: records.append(args),
                     "time": SimpleNamespace(monotonic=monotonic, sleep=sleep)}
            if write_error:
                def receipt_open(path, *args, **kwargs):
                    if Path(path) == diagnostic:
                        raise OSError("private-write-error")
                    return open(path, *args, **kwargs)
                scope["open"] = receipt_open
            error = None
            try:
                exec(compile(block, str(self.SOURCE), "exec"), scope)
            except (RuntimeError, OSError) as caught:
                error = caught
            return SimpleNamespace(error=error, actions=actions, keys=keys, records=records,
                resets=reset_receipts, sleeps=sleeps,
                diagnostic=json.loads(diagnostic.read_text()) if diagnostic.exists() else None,
                legacy=json.loads(legacy.read_text()) if legacy.exists() else None)

    def test_failed_final_off_retains_exact_predicates_before_reset(self):
        for mutation, failed in (({"percent": 100.002}, "percent"),
                                 ({"muted": True}, "unmuted"),
                                 ({"amplified": True}, "amplified"),
                                 ({"sink_id": 45}, "same_sink"),
                                 ({"sink_name": "private-unexpected-name"}, "alsa_output")):
            with self.subTest(failed=failed):
                result = self.run_audio(change=mutation)
                self.assertIsInstance(result.error, RuntimeError)
                self.assertIsNone(result.legacy)
                self.assertEqual(result.records, [])
                self.assertIsNotNone(result.diagnostic)
                self.assertEqual(result.resets, [result.diagnostic])
                self.assertEqual([case["passed"] for case in result.diagnostic], [True, True, True, False])
                final = result.diagnostic[-1]
                self.assertEqual((final["mode"], final["expected_percent"]), ("off", 100.0))
                self.assertEqual(final["initial"]["sink_id"], 44)
                checks = final["samples"][-1]["checks"]
                self.assertEqual([key for key, passed in checks.items() if not passed], [failed])
                actual = final["samples"][-1]["actual"]
                if "percent" in mutation:
                    self.assertEqual(actual["percent"], mutation["percent"])
                encoded = json.dumps(result.diagnostic)
                self.assertNotIn("private", encoded)
                self.assertNotIn("never-copy-this", encoded)

    def test_amplified_ceiling_is_gnomes_pa_volume_ui_max_not_a_truncation(self):
        # gvc's PA_VOLUME_UI_MAX = pa_sw_volume_from_dB(+11) = 99957/65536.
        self.assertAlmostEqual(lane.GNOME_UI_MAX_PERCENT, 152.52227783203125, places=12)
        self.assertLess(abs(self.GSD_UI_MAX - lane.GNOME_UI_MAX_PERCENT), 0.001)
        # A ceiling written with four decimals (1.5252) is short of GNOME's.
        result = self.run_audio(high=152.52)
        self.assertIsInstance(result.error, RuntimeError)
        self.assertIsNone(result.legacy)
        self.assertEqual([case["passed"] for case in result.diagnostic][:3], [True, True, False])
        self.assertEqual(result.diagnostic[2]["expected_percent"], lane.GNOME_UI_MAX_PERCENT)
        self.assertEqual(result.diagnostic[2]["key_handler"], "gsd-media-keys")

    def test_ceiling_requires_the_guests_packaged_media_keys_owner(self):
        self.assertIsNone(self.run_audio(media_keys=self.GSD).error)
        truncated = self.run_audio(high=self.NATIVE_UI_MAX, media_keys=self.GSD)
        self.assertIsInstance(truncated.error, RuntimeError)
        for media_keys in (self.UNOWNED, {"ok": False, "owner": [":1.9", 7]}):
            with self.subTest(media_keys=media_keys):
                result = self.run_audio(high=self.NATIVE_UI_MAX, media_keys=media_keys)
                self.assertIsInstance(result.error, RuntimeError)
                self.assertEqual(result.records, [])
                self.assertEqual(result.actions[-1], "audio-amplification-reset")

    def test_success_preserves_audio_receipt_actions_and_verdict(self):
        result = self.run_audio()
        self.assertIsNone(result.error)
        self.assertEqual(len(result.legacy), 4)
        self.assertEqual([v["percent"] for v in result.legacy],
                         [100.0, 104.0, self.GSD_UI_MAX, 100.0])
        self.assertEqual(result.keys, ["volumeup"] * 4)
        self.assertEqual(result.sleeps, [0.3] * 4)
        self.assertEqual(result.records[0][:2], ("V-AUDIO-AMPLIFICATION", True))
        self.assertEqual(result.actions[-1], "audio-amplification-reset")
        self.assertEqual(len(result.actions), 9)

    def test_exact_gnome_precision_stays_unchanged(self):
        for percent, passes in ((100.000001, True), (99.998, False), (100.0012, False)):
            with self.subTest(percent=percent):
                result = self.run_audio(change={"percent": percent})
                self.assertEqual(result.error is None, passes)

    def test_history_cap_is_only_retention_and_keeps_last_sample(self):
        result = self.run_audio(change={"percent": 100.002}, dense=True)
        self.assertIsInstance(result.error, RuntimeError)
        self.assertIsNotNone(result.diagnostic)
        final = result.diagnostic[-1]
        self.assertGreater(final["poll_count"], 64)
        self.assertEqual(len(final["samples"]), 64)
        self.assertEqual(final["samples"][-1]["actual"]["percent"], 100.002)
        self.assertEqual(result.actions.count("audio-amplification-read"), final["poll_count"] + 3)
        self.assertEqual(result.sleeps.count(0.2), final["poll_count"])

    def test_setup_failure_keeps_completed_cases_without_exception_text(self):
        result = self.run_audio(setup_error=True)
        self.assertIsInstance(result.error, RuntimeError)
        self.assertIsNotNone(result.diagnostic)
        final = result.diagnostic[-1]
        self.assertIsNone(final["initial"])
        self.assertEqual(final["samples"], [])
        self.assertFalse(final["passed"])
        self.assertEqual(result.resets, [result.diagnostic])
        self.assertNotIn("private", json.dumps(result.diagnostic))

    def test_receipt_write_failure_still_resets(self):
        result = self.run_audio(write_error=True)
        self.assertIsInstance(result.error, OSError)
        self.assertEqual(result.actions[-1], "audio-amplification-reset")
        self.assertEqual(result.resets, [None])

    def test_projection_rejects_private_or_unbounded_values(self):
        for percent in (float("nan"), float("inf"), 10 ** 1000, True, "private"):
            sample = lane.amplification_observation({"percent": percent, "muted": "private",
                "amplified": 1, "sink_id": 10 ** 1000, "sink_name": "private", "extra": "private"})
            self.assertEqual(sample, {"percent": None, "muted": None, "amplified": None,
                                      "sink_id": None, "alsa_output": False})
            json.dumps(sample, allow_nan=False)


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


class OrcaCommandWindow(unittest.TestCase):
    def check(self, started=10.0, ready=10.5, before=11.0, after=11.1, samples=96000):
        return lane.require_speech_trigger_window({"receipt": {"started_monotonic": started,
            "ready_monotonic": ready}}, {"guest_monotonic": before}, {"guest_monotonic": after}, samples)
    def test_original_trigger_in_actual_bounded_pcm_window(self):
        self.check()
    def test_delayed_trigger_and_exact_end_refused_without_padding(self):
        for before, after in ((14.0, 14.1), (13.9, 14.0), (11.1, 11.0), (10.4, 11.0)):
            with self.subTest(before=before, after=after), self.assertRaises(RuntimeError):
                self.check(before=before, after=after)
    def test_finite_original_receipts_and_sample_bound_required(self):
        for kwargs in ({"started": float("nan")}, {"ready": float("inf")}, {"before": True},
                       {"after": -1}, {"samples": 96001}, {"samples": True}, {"ready": 9.9}):
            with self.subTest(kwargs=kwargs), self.assertRaises(RuntimeError): self.check(**kwargs)


class OrcaPublicWindow(unittest.TestCase):
    def receipts(self):
        profile = {"name": "public-navigation", "rate": 24000, "channels": 1,
                   "sample_width": 2, "sample_count": 192000, "runtime_max_sec": 12}
        return ({"receipt": {"profile": dict(profile), "started_monotonic": 241.86064434,
                             "ready_monotonic": 242.236375991}},
                {"receipt": {"profile": dict(profile)}},
                {"guest_monotonic": 243.524247449}, {"guest_monotonic": 247.041191809})
    def test_original_actual_full_navigation_bracket_needs_actual_samples(self):
        args = self.receipts()
        lane.require_public_speech_window(*args, 192000)
        with self.assertRaises(RuntimeError): lane.require_public_speech_window(*args, 96000)
    def test_exact_actual_end_delayed_reversed_or_preready_trigger_rejected(self):
        for before, after in ((243, 249.86064434), (243, 250), (244, 243), (242, 243)):
            args = self.receipts()
            args[2]["guest_monotonic"] = before; args[3]["guest_monotonic"] = after
            with self.subTest(before=before, after=after), self.assertRaises(RuntimeError):
                lane.require_public_speech_window(*args, 192000)
    def test_finite_samples_and_original_matching_profile_required(self):
        for key, value in (("rate", True), ("sample_count", 192001), ("name", "native-command"),
                           ("channels", 2), ("runtime_max_sec", 13)):
            args = self.receipts(); args[1]["receipt"]["profile"][key] = value
            with self.subTest(key=key), self.assertRaises(RuntimeError):
                lane.require_public_speech_window(*args, 192000)
        for samples in (True, -1, 192001, 192000.0):
            with self.subTest(samples=samples), self.assertRaises(RuntimeError):
                lane.require_public_speech_window(*self.receipts(), samples)
        for value in (True, float("nan"), float("inf"), -1):
            args = self.receipts(); args[3]["guest_monotonic"] = value
            with self.subTest(value=value), self.assertRaises(RuntimeError):
                lane.require_public_speech_window(*args, 192000)
    def test_guest_fixed_profiles_and_changed_recording_refused(self):
        source = Path(lane.__file__).parents[1] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        nodes = [n for n in ast.parse(source.read_text()).body if isinstance(n, ast.FunctionDef)
                 and n.name in {"speech_capture_profile", "recording_profile"}]
        scope = {}; exec(compile(ast.Module(body=nodes, type_ignores=[]), "actual-profile", "exec"), scope)
        for name, count, limit in (("native-command", 96000, 8), ("public-navigation", 192000, 12)):
            profile = scope["speech_capture_profile"](name)
            self.assertEqual((profile["sample_count"], profile["runtime_max_sec"]), (count, limit))
            self.assertEqual(scope["recording_profile"]({"profile": profile}), profile)
            with self.assertRaises(RuntimeError):
                scope["recording_profile"]({"profile": dict(profile, channels=True)})
        for name in (True, [], "private", "public-navigation-extra"):
            with self.assertRaises(RuntimeError): scope["speech_capture_profile"](name)


class OrcaCommandCleanup(unittest.TestCase):
    def exercise(self, failure, cleanup_failure=False):
        source = Path(lane.__file__).read_text()
        node = next(n for n in ast.walk(ast.parse(source))
                    if isinstance(n, ast.FunctionDef) and n.name == "native_command")
        calls = []
        original = RuntimeError("controlled original command failure")
        secondary = ValueError("controlled cleanup failure")
        class Agent:
            def run(self, action):
                calls.append(action)
                if action == "orca-speech-start":
                    if failure == "start": raise original
                    return {}
                if action == "orca-speech-end":
                    if cleanup_failure: raise secondary
                    return {}
                if action == "orca-speech-trigger" and failure == "trigger": raise original
                if action == "orca-read":
                    if failure == "read": raise original
                    return {"keyboard": {"grab_all": failure != "grab"}}
                return {}
        def keys(*args):
            if failure == "keys": raise original
        with tempfile.TemporaryDirectory() as temporary:
            scope = {"agent": Agent(), "qmp": SimpleNamespace(keys=keys),
                     "time": SimpleNamespace(sleep=lambda _: None), "os": os,
                     "json": json, "evidence": temporary}
            exec(compile(ast.Module(body=[node], type_ignores=[]), "actual-native-command", "exec"), scope)
            with self.assertRaises(Exception) as raised:
                scope["native_command"]("controlled", "controlled-test")
            if failure is None: self.assertIs(raised.exception, secondary)
            elif failure != "grab": self.assertIs(raised.exception, original)
            else: self.assertIsInstance(raised.exception, RuntimeError)
            self.assertEqual(calls.count("orca-speech-end"), 0 if failure == "start" else 1)
            receipt = Path(temporary, "controlled-failure.json")
            if failure == "start": self.assertFalse(receipt.exists())
            else:
                self.assertEqual(json.loads(receipt.read_text()), {
                    "primary_error_type": "RuntimeError" if failure is not None else None,
                    "cleanup_error_type": "ValueError" if cleanup_failure else None})
                self.assertNotIn("controlled original", receipt.read_text())
    def test_actual_midcommand_failures_close_original_recording_once(self):
        for failure in ("trigger", "keys", "read", "grab"):
            with self.subTest(failure=failure): self.exercise(failure)
    def test_actual_cleanup_failure_preserves_original_command_error(self):
        self.exercise("keys", cleanup_failure=True)
    def test_actual_cleanup_only_failure_remains_failed(self):
        self.exercise(None, cleanup_failure=True)
    def test_actual_start_failure_uses_existing_start_cleanup_only(self):
        self.exercise("start")


class OrcaFixturePackages(unittest.TestCase):

    def test_current_build_session_environment_fixes_locale_and_ci_diagnostics(self):
        # gdm-wayland-session lets GDM's own LANG win over the imported user
        # manager environment; LC_ALL, which GDM does not set, overrides it.
        source = (Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/Containerfile").read_text()
        block = source.split("> /usr/share/tuna-vm/environment.conf", 1)[1].split(">> /usr/share/tuna-vm/environment.conf", 1)[0]
        lines = [line.strip().strip("'\\").strip() for line in block.splitlines()]
        for setting in ("LC_ALL=C.UTF-8", "LANGUAGE=C", "TUNA_PERF_TRACE=1", "TUNA_VM_PUBLIC_SEARCH_DIAGNOSTICS=1"):
            self.assertIn(setting, " ".join(lines))
        self.assertIn("COPY packaging/marlin/vm-lane/tuna-vm-orca-token "
                      "/usr/lib/systemd/user-environment-generators/90-tuna-vm-orca-token", source)
        # Fixture setup policy only, not a genuine reader or translated-label proof.

    def test_desktop_fixture_user_holds_datetime_privileged_group(self):
        # The ordinary session user seeds the manual timezone baseline and
        # gsd-datetime applies the automatic zone; both need GNOME's
        # privileged group (wheel), otherwise SetTimezone hangs on an
        # unanswered polkit challenge until the command timeout. The
        # datetime proof judges actual membership, so this pins the grant.
        source = (Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/Containerfile").read_text()
        creations = [line.strip() for line in source.splitlines()
                     if "useradd" in line and "tuna-test" in line]
        self.assertEqual(len(creations), 1)
        self.assertIn("-G wheel", creations[0])
        # Image recipe policy only, not a guest group-membership proof.

    def run_orca_admission(self, orca, atspi):
        # Execute the VM layer's actual Orca/AT-SPI version admission with
        # stub package queries; a missing package prints nothing.
        source = (Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/Containerfile").read_text()
        checks = [line.strip().removeprefix("&& ").removesuffix(" \\") for line in source.splitlines()
                  if "vercmp" in line]
        self.assertEqual(len(checks), 2)
        with tempfile.TemporaryDirectory() as temporary:
            binary = Path(temporary)
            (binary / "pacman").write_text("#!/bin/sh\n"
                f"case \"$2\" in orca) {'echo orca ' + orca if orca else 'exit 1'};; "
                f"at-spi2-core) echo at-spi2-core {atspi};; esac\n")
            (binary / "vercmp").write_text("#!/usr/bin/env python3\nimport sys\n"
                "key=lambda v:[int(p) for p in v.split('-')[0].split('.')] if v else [-1]\n"
                "a,b=key(sys.argv[1]),key(sys.argv[2]); print((a>b)-(a<b))\n")
            for name in ("pacman", "vercmp"):
                (binary / name).chmod(0o755)
            return subprocess.run(["sh", "-c", " && ".join(checks)], capture_output=True, text=True, timeout=10,
                                  env={**os.environ, "PATH": str(binary) + os.pathsep + os.environ["PATH"]}).returncode

    def test_vm_layer_requires_distribution_orca_51_and_sufficient_atspi(self):
        self.assertEqual(self.run_orca_admission("51.2-1", "2.62.2-1"), 0)
        self.assertEqual(self.run_orca_admission("51.0-1", "2.58.6-1"), 0)
        self.assertNotEqual(self.run_orca_admission("50.3-1", "2.62.2-1"), 0)
        self.assertNotEqual(self.run_orca_admission("", "2.62.2-1"), 0)
        self.assertNotEqual(self.run_orca_admission("51.2-1", "2.58.5-1"), 0)
        source = (Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/Containerfile").read_text()
        body = source.split("RUN mkdir -p /usr/share/tuna-vm", 1)[1]
        self.assertLess(body.index("pacman -Syu"), body.index("vercmp"))
        self.assertIn('assert Atspi.Accessible.__hash__.__module__ == "gi.overrides.Atspi"', body)
        # Recipe execution with stubs only; the booted lane proves the reader.


class OrcaStagedDiagnostic(unittest.TestCase):
    def agent_scope(self, *names):
        source = Path(__file__).resolve().parent / "vm_guest_agent.py"
        tree = ast.parse(source.read_text())
        nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in set(names)]
        consts = [n for n in tree.body if isinstance(n, ast.Assign)
                  and any(isinstance(t, ast.Name) and t.id in {"FOCUS_STAGES", "FOCUS_OPERATIONS"} for t in n.targets)]
        scope = {"json": json, "base64": base64, "binascii": __import__("binascii")}
        exec(compile(ast.Module(body=nodes + consts, type_ignores=[]), str(source), "exec"), scope)
        return scope
    def guest_scope(self, *names):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        nodes = [n for n in tree.body if (isinstance(n, ast.FunctionDef) and n.name in set(names))
                 or (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name)
                     and t.id in {"FOCUS_ERROR_TYPES", "FOCUS_STAGES", "FOCUS_OPERATIONS"} for t in n.targets))]
        scope = {"json": json, "subprocess": subprocess}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(source), "exec"), scope)
        return scope
    def test_focus_failure_schema_accepts_fixed_stage_and_legacy_shape(self):
        scope = self.agent_scope("valid_focus_error", "focus_failure_diagnostic")
        decode = scope["focus_failure_diagnostic"]
        def encode(value): return base64.b64encode(json.dumps(value).encode()).decode()
        staged = {"focus_error_type": "RuntimeError", "focus_stage": "reader-principal"}
        self.assertEqual(decode(encode(staged)), staged)
        legacy = {"focus_error_type": "KeyError"}
        self.assertEqual(decode(encode(legacy)), legacy)
        for bad in [dict(staged, focus_stage="private-zone"), dict(staged, focus_stage="helper ",
                    focus_error_type="private"), dict(staged, argv="private"),
                    {"focus_stage": "helper"}, {"focus_error_type": "OtherError", "focus_stage": "helper"},
                    dict(staged, focus_stage=["helper"])]:
            self.assertIsNone(decode(encode(bad)))
        self.assertIsNone(decode("not-base64"))
        # Fault injection verifies schema bounds; no live guest round trip.
    def test_native_focus_failures_preserve_only_fixed_types_across_guest_and_host(self):
        from contextlib import redirect_stdout
        decode = self.agent_scope("valid_focus_error", "focus_failure_diagnostic")["focus_failure_diagnostic"]
        for name in ("TypeError", "AttributeError", "CalledProcessError", "TimeoutExpired", "Error"):
            with self.subTest(error_type=name):
                scope = self.guest_scope("shell_navigation_focus")
                scope["orca_observation"] = lambda: {"ready": True, "state": "active", "display": ["wayland-0"]}
                scope["STATE"] = SimpleNamespace(read_text=lambda: '{"locked": false}')
                scope["inventory"] = lambda: {"processes": [{"executable": "tuna-shell-gtk", "uid": 1000,
                                                             "pid": 1083, "start_ticks": 1187}]}
                scope["OWNER"] = SimpleNamespace(pw_uid=1000)
                def helper(*args, **kwargs):
                    raise subprocess.CalledProcessError(1, args,
                        output=json.dumps({"focus_error_type": name}), stderr="private query and argument")
                scope["call"] = helper
                stream = io.StringIO()
                with redirect_stdout(stream), self.assertRaises(SystemExit) as exited:
                    scope["shell_navigation_focus"]("shell", 1083, 1187, controlled=True)
                self.assertEqual(exited.exception.code, 1)
                encoded = base64.b64encode(stream.getvalue().encode()).decode()
                self.assertEqual(decode(encoded), {"focus_error_type": name, "focus_stage": "helper"})
                self.assertNotIn("private", stream.getvalue())
                # The same errors before/after the helper remain typed failures.
                error_type = type(name, (Exception,), {})
                def failed_principal():
                    raise error_type("private reader observation")
                scope["orca_observation"] = failed_principal
                stream = io.StringIO()
                with redirect_stdout(stream), self.assertRaises(SystemExit) as exited:
                    scope["shell_navigation_focus"]("shell", controlled=True)
                self.assertEqual(exited.exception.code, 1)
                encoded = base64.b64encode(stream.getvalue().encode()).decode()
                self.assertEqual(decode(encoded), {"focus_error_type": name, "focus_stage": "reader-principal"})
                self.assertNotIn("private", stream.getvalue())
        # Injected failure transport only. Genuine AT-SPI navigation still needs CI.

    def test_helper_operations_are_fixed_and_survive_only_the_helper_stage(self):
        from contextlib import redirect_stdout
        host = self.agent_scope("valid_focus_error", "focus_failure_diagnostic")
        decode = host["focus_failure_diagnostic"]
        guest = self.guest_scope("shell_navigation_focus")
        helper = PublicOrcaNavigation().focus_module()
        self.assertEqual(helper.FOCUS_OPERATIONS, host["FOCUS_OPERATIONS"])
        self.assertEqual(helper.FOCUS_OPERATIONS, guest["FOCUS_OPERATIONS"])
        guest["orca_observation"] = lambda: {"ready": True, "state": "active", "display": ["wayland-0"]}
        guest["STATE"] = SimpleNamespace(read_text=lambda: '{"locked": false}')
        guest["inventory"] = lambda: {"processes": [{"executable": "tuna-shell-gtk", "uid": 1000,
                                                     "pid": 1083, "start_ticks": 1187}]}
        guest["OWNER"] = SimpleNamespace(pw_uid=1000)
        for operation in sorted(helper.FOCUS_OPERATIONS):
            with self.subTest(operation=operation):
                def failed(*args, **kwargs):
                    raise subprocess.CalledProcessError(1, args, output=json.dumps({
                        "focus_error_type": "TypeError", "focus_operation": operation}), stderr="private data")
                guest["call"] = failed
                stream = io.StringIO()
                with redirect_stdout(stream), self.assertRaises(SystemExit) as exited:
                    guest["shell_navigation_focus"]("shell", 1083, 1187, controlled=True)
                self.assertEqual(exited.exception.code, 1)
                expected = {"focus_error_type": "TypeError", "focus_stage": "helper", "focus_operation": operation}
                self.assertEqual(decode(base64.b64encode(stream.getvalue().encode()).decode()), expected)
                self.assertNotIn("private", stream.getvalue())
                self.assertFalse(host["valid_focus_error"](dict(expected, focus_stage="reader-principal")))
        for operation in ("private entry", ["tree-name"], None, 7):
            def failed(*args, **kwargs):
                raise subprocess.CalledProcessError(1, args, output=json.dumps({
                    "focus_error_type": "TypeError", "focus_operation": operation}))
            guest["call"] = failed
            stream = io.StringIO()
            with redirect_stdout(stream), self.assertRaises(SystemExit) as exited:
                guest["shell_navigation_focus"]("shell", 1083, 1187, controlled=True)
            self.assertEqual(exited.exception.code, 1)
            self.assertEqual(stream.getvalue(), "")
            self.assertFalse(host["valid_focus_error"]({"focus_error_type": "TypeError",
                "focus_stage": "helper", "focus_operation": operation}))
        # Fault-injected transport only; no claim of genuine AT-SPI execution.

    def test_helper_error_serialization_never_emits_exception_details(self):
        from contextlib import redirect_stdout
        import sys
        helper = PublicOrcaNavigation().focus_module()
        tree = ast.parse(Path(helper.__file__).read_text())
        main = next(n for n in tree.body if isinstance(n, ast.If) and "__name__" in ast.unparse(n.test))
        observed = []
        def failed(*args, **kwargs):
            observed.append(args)
            raise TypeError("private query and field value")
        scope = {"__name__": "__main__", "json": json, "sys": SimpleNamespace(argv=["helper", "1083", "1187", "tuna-shell-gtk", "wayland-0"]),
                 "observe": failed, "FOCUS_OPERATION": "atspi-owner", "FOCUS_OPERATIONS": helper.FOCUS_OPERATIONS}
        stream = io.StringIO()
        with redirect_stdout(stream), self.assertRaises(SystemExit) as exited:
            exec(compile(ast.Module(body=[main], type_ignores=[]), helper.__file__, "exec"), scope)
        self.assertEqual(exited.exception.code, 1)
        self.assertEqual(len(observed), 1)
        self.assertEqual(json.loads(stream.getvalue()), {"focus_error_type": "TypeError", "focus_operation": "atspi-owner"})
        self.assertNotIn("private", stream.getvalue())
        private = "private-query-and-field-value"
        for arguments in ([private, "1187", "tuna-shell-gtk", "wayland-0"],
                          ["1083", "1187", "tuna-shell-gtk", "wayland-0", private]):
            with self.subTest(arguments=arguments):
                result = subprocess.run([sys.executable, helper.__file__, *arguments],
                                        capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(json.loads(result.stdout), {
                    "focus_error_type": "ValueError", "focus_operation": "arguments"})
                self.assertNotIn(private, result.stdout + result.stderr)
                self.assertEqual(result.stderr, "")

    def test_speech_failure_schema_accepts_observation_stage(self):
        scope = self.agent_scope("speech_failure_diagnostic")
        decode = scope["speech_failure_diagnostic"]
        cleanup = {"unit_departed": True, "presenter_closed": True, "errors": []}
        def encode(value): return base64.b64encode(json.dumps({"orca_speech_error": value}).encode()).decode()
        staged = {"exception_type": "CalledProcessError", "cleanup": cleanup,
                  "returncode": 1, "stage": "selection"}
        self.assertEqual(decode(encode(staged)), staged)
        unstaged = {"exception_type": "RuntimeError", "cleanup": cleanup}
        self.assertEqual(decode(encode(unstaged)), unstaged)
        for bad in [dict(staged, stage="private-probe"), dict(staged, stage="selection ",
                    returncode=256), dict(staged, argv="private"), dict(staged, stage=["selection"])]:
            self.assertIsNone(decode(encode(bad)))
        # Fault injection verifies schema bounds; no live audio capture.
    def test_focus_reader_principal_failure_names_stage(self):
        from contextlib import redirect_stdout
        scope = self.guest_scope("shell_navigation_focus")
        def unreadable(): raise RuntimeError("original genuine Orca 51 is required")
        scope["orca_observation"] = unreadable
        stream = io.StringIO()
        with redirect_stdout(stream):
            with self.assertRaises(SystemExit) as exited:
                scope["shell_navigation_focus"]("shell", controlled=True)
        self.assertEqual(exited.exception.code, 1)
        self.assertEqual(json.loads(stream.getvalue()),
                         {"focus_error_type": "RuntimeError", "focus_stage": "reader-principal"})
        # Fault injection verifies the stage envelope; no genuine reader observation.
    def test_focus_helper_failure_names_helper_stage(self):
        from contextlib import redirect_stdout
        scope = self.guest_scope("shell_navigation_focus")
        scope["orca_observation"] = lambda: {"ready": True, "state": "active", "display": ["wayland-0"]}
        scope["STATE"] = SimpleNamespace(read_text=lambda: '{"locked": false}')
        scope["inventory"] = lambda: {"processes": [{"executable": "tuna-shell-gtk", "uid": 1000,
                                                     "pid": 1083, "start_ticks": 1187}]}
        scope["OWNER"] = SimpleNamespace(pw_uid=1000)
        def helper(*args, **kwargs):
            raise subprocess.CalledProcessError(1, args,
                output=json.dumps({"focus_error_type": "RuntimeError"}))
        scope["call"] = helper
        stream = io.StringIO()
        with redirect_stdout(stream):
            with self.assertRaises(SystemExit) as exited:
                scope["shell_navigation_focus"]("shell", 1083, 1187, controlled=True)
        self.assertEqual(exited.exception.code, 1)
        self.assertEqual(json.loads(stream.getvalue()),
                         {"focus_error_type": "RuntimeError", "focus_stage": "helper"})
        # Fault injection verifies the helper stage; no genuine shell navigation.
    def test_speech_end_failure_carries_observation_stage(self):
        from contextlib import redirect_stdout
        scope = self.guest_scope("fail_speech", "speech_error_type")
        cleanup = {"unit_departed": True, "presenter_closed": True, "errors": []}
        stream = io.StringIO()
        with redirect_stdout(stream):
            with self.assertRaises(SystemExit):
                scope["fail_speech"](RuntimeError("original observation failed"), cleanup, "selection")
        diagnostic = json.loads(stream.getvalue())["orca_speech_error"]
        self.assertEqual((diagnostic["exception_type"], diagnostic["stage"]), ("RuntimeError", "selection"))
        with self.assertRaises(ValueError):
            scope["fail_speech"](RuntimeError("x"), cleanup, "private-probe")
        # Fault injection verifies the stage envelope; no genuine recording lifecycle.


class ShellStartupDiagnostics(unittest.TestCase):
    def test_transport_failure_is_retained_and_closed(self):
        agent = unittest.mock.Mock()
        agent.run.side_effect = TimeoutError("bounded capture expired")
        with tempfile.TemporaryDirectory() as directory:
            destination = Path(directory) / "stack.json"
            with patch.object(lane.guest_agent, "GuestAgent", return_value=agent):
                lane.dump_shell_stack("socket", destination)
            self.assertEqual(json.loads(destination.read_text()),
                             {"error": "bounded capture expired"})
            agent.run.assert_called_once_with("shell-stack", timeout=120)
            agent.close.assert_called_once()

    def test_backtraces_survive_transport(self):
        agent = unittest.mock.Mock()
        observed = {"shells": [{"pid": 1234, "threads": [], "backtraces": "stack"}]}
        agent.run.return_value = observed
        with tempfile.TemporaryDirectory() as directory:
            destination = Path(directory) / "stack.json"
            with patch.object(lane.guest_agent, "GuestAgent", return_value=agent):
                lane.dump_shell_stack("socket", destination)
            self.assertEqual(json.loads(destination.read_text()), observed)
            agent.close.assert_called_once()

    def probe(self, gdb_error=None):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        function = next(node for node in ast.parse(source.read_text()).body
                        if isinstance(node, ast.FunctionDef) and node.name == "shell_stack")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for pid, executable in ((1234, "tuna-shell-gtk"), (1235, "unrelated")):
                process = root / str(pid)
                process.mkdir()
                (process / "exe").symlink_to("/usr/bin/" + executable)
                task = process / "task" / str(pid)
                task.mkdir(parents=True)
                for name, text in (("comm", executable), ("wchan", "futex_wait"),
                                   ("stack", "kernel wait"), ("syscall", "202"),
                                   ("stat", f"{pid} ({executable}) S")):
                    (task / name).write_text(text)
            run = unittest.mock.Mock(return_value=SimpleNamespace(stdout="#0 futex_wait", stderr=""))
            if gdb_error:
                run.side_effect = gdb_error
            scope = {"pathlib": SimpleNamespace(Path=lambda path: root if path == "/proc" else Path(path)),
                     "os": os,
                     "OWNER": SimpleNamespace(pw_uid=os.getuid()), "SHELL_GTK": "tuna-shell-gtk",
                     "subprocess": SimpleNamespace(run=run, TimeoutExpired=lane.subprocess.TimeoutExpired)}
            exec(compile(ast.Module(body=[function], type_ignores=[]), str(source), "exec"), scope)
            result = scope["shell_stack"]()
            run.assert_called_once()
            command = run.call_args.args[0]
            self.assertEqual(command[-2:], ["-p", "1234"])
            self.assertIn("thread apply all bt", command)
            self.assertIn("set print frame-arguments none", command)
            self.assertEqual(run.call_args.kwargs["timeout"], 90)
            return result["shells"][0]

    def test_only_session_shell_is_attached_and_every_thread_is_retained(self):
        result = self.probe()
        self.assertEqual(result["pid"], 1234)
        self.assertEqual(result["threads"][0]["wait_site"], "futex_wait")
        self.assertEqual(result["threads"][0]["state"], "S")
        self.assertEqual(result["backtraces"], "#0 futex_wait")

    def test_gdb_failure_preserves_kernel_wait_information(self):
        result = self.probe(lane.subprocess.TimeoutExpired("gdb", 90))
        self.assertEqual(result["threads"][0]["wait_site"], "futex_wait")
        self.assertEqual(result["backtraces"], "unavailable: TimeoutExpired")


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


class OrcaReadFailure(unittest.TestCase):
    def test_failed_observation_emits_safe_receipt_and_keeps_exit_one(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        main = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "main")
        branch = next(n for n in ast.walk(main) if isinstance(n, ast.If)
                      and isinstance(n.test, ast.Compare) and any(isinstance(v, ast.Constant) and v.value == "orca-read"
                          for v in n.test.comparators))
        def observe(): raise RuntimeError("private-error-text")
        scope = {"orca_observation": observe, "orca_read_error": lambda error: {"exception_type": type(error).__name__}, "json": json}
        with patch("sys.stdout", new_callable=io.StringIO) as out:
            with self.assertRaises(SystemExit) as caught:
                exec(compile(ast.Module(body=branch.body, type_ignores=[]), str(source), "exec"), scope)
        self.assertEqual(caught.exception.code, 1)
        self.assertTrue(caught.exception.__suppress_context__)
        self.assertEqual(json.loads(out.getvalue()), {"orca_read_error": {"exception_type": "RuntimeError"}})
        self.assertNotIn("private-error-text", out.getvalue())

    def test_failed_read_rejects_arbitrary_private_or_invalid_schema(self):
        actor = lane.guest_agent.GuestAgent.__new__(lane.guest_agent.GuestAgent)
        actor._caller_deadline = None
        invalid = [{"exception_type": "private-token"},
                   {"exception_type": "CalledProcessError", "argv": "private-token"},
                   {"exception_type": "CalledProcessError", "returncode": True},
                   {"exception_type": "CalledProcessError", "returncode": 256},
                   {"exception_type": "RuntimeError", "returncode": 1},
                   {"exception_type": "RuntimeError", "errno": 1},
                   {"exception_type": "CalledProcessError", "returncode": 1,
                    "dbus_method": "SetLogFileForTesting", "stderr": "private-token"},
                   {"exception_type": "CalledProcessError", "returncode": 1,
                    "dbus_method": "GetVersion", "stderr": "x" * 513},
                   {"exception_type": "CalledProcessError", "returncode": 1,
                    "dbus_method": "GetVersion", "stderr": "\x00private-token"}]
        for value in invalid:
            output = base64.b64encode(json.dumps({"orca_read_error": value}).encode()).decode()
            failure = {"exited": True, "exitcode": 1, "out-data": output}
            with patch.object(actor, "command", side_effect=[{"pid": 10}, failure]):
                with self.assertRaisesRegex(RuntimeError, r"guest lifecycle orca-read failed \(exit=1\)") as caught:
                    actor.run("orca-read")
            self.assertNotIn("private-token", str(caught.exception))
        # Schema/privacy policy only; the retained real VM failure remains unexplained.

    def test_read_diagnostics_preserve_only_fixed_public_dbus_failure(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helper = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                      and node.name == "orca_read_error")
        scope = {"subprocess": lane.subprocess}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(source), "exec"), scope)
        diagnose = scope["orca_read_error"]
        command = ["runuser", "-u", "tuna-test", "--", "env", "PRIVATE_ENV=do-not-copy",
                   "busctl", "--user", "call", "org.freedesktop.DBus", "/org/freedesktop/DBus",
                   "org.freedesktop.DBus", "GetConnectionUnixProcessID", "s", ":1.527"]
        error = lane.subprocess.CalledProcessError(1, command, stderr="Call failed: owner vanished\n" + "x" * 1024)
        result = diagnose(error)
        self.assertEqual(result["dbus_method"], "GetConnectionUnixProcessID")
        self.assertEqual(result["returncode"], 1)
        self.assertEqual(len(result["stderr"]), 512)
        self.assertNotIn("PRIVATE_ENV", json.dumps(result))
        for unsafe in (["orca", "--testing-token=do-not-copy"],
                       [*command[:-3], "SetLogFileForTesting", "ss", "do-not-copy"]):
            result = diagnose(lane.subprocess.CalledProcessError(1, unsafe, stderr="do-not-copy"))
            self.assertNotIn("stderr", result)
            self.assertNotIn("do-not-copy", json.dumps(result))
        self.assertEqual(diagnose(FileNotFoundError(2, "do-not-copy")),
                         {"exception_type": "FileNotFoundError", "errno": 2})
    def test_guest_transport_keeps_read_failure_and_other_action_output_private(self):
        diagnostic = {"orca_read_error": {"exception_type": "CalledProcessError",
                      "returncode": 1, "dbus_method": "GetVersion", "stderr": "Call failed: owner vanished"}}
        failed = {"exited": True, "exitcode": 1,
                  "out-data": base64.b64encode(json.dumps(diagnostic).encode()).decode(),
                  "err-data": base64.b64encode(b"private arbitrary traceback").decode()}
        actor = lane.guest_agent.GuestAgent.__new__(lane.guest_agent.GuestAgent)
        actor._caller_deadline = None
        for action in ("orca-read", "orca-speech-start"):
            with patch.object(actor, "command", side_effect=[{"pid": 10}, failed]):
                with self.assertRaises(RuntimeError) as caught:
                    actor.run(action)
            message = str(caught.exception)
            self.assertNotIn("private arbitrary traceback", message)
            if action == "orca-read":
                self.assertIn("owner vanished", message)
                self.assertIn("failed (exit=1)", message)
            else:
                self.assertNotIn("owner vanished", message)
        malformed = ["!", base64.b64encode(b"\xff").decode(),
                     base64.b64encode(b"[").decode(), base64.b64encode(b"[]").decode(),
                     base64.b64encode(b"x" * 4097).decode(), "A" * 5465, None, ["not text"]]
        for output in malformed:
            with patch.object(actor, "command", side_effect=[{"pid": 10}, {**failed, "out-data": output}]):
                with self.assertRaisesRegex(RuntimeError, r"guest lifecycle orca-read failed \(exit=1\)"):
                    actor.run("orca-read")

    def test_strip_stop_failure_record_reaches_the_lane_error(self):
        actor = lane.guest_agent.GuestAgent.__new__(lane.guest_agent.GuestAgent)
        actor._caller_deadline = None
        record = {"exception_type": "FileNotFoundError", "errno": 2, "stage": "launcher",
                  "message": "[Errno 2] No such file or directory: '/proc/11088/exe'"}
        failed = {"exited": True, "exitcode": 1,
                  "out-data": base64.b64encode(json.dumps({"strip_stop_error": record}).encode()).decode(),
                  "err-data": base64.b64encode(b"private arbitrary traceback").decode()}
        with patch.object(actor, "command", side_effect=[{"pid": 10}, failed]):
            with self.assertRaises(RuntimeError) as caught:
                actor.run("strip-stop", "a" * 32)
        message = str(caught.exception)
        self.assertIn("guest lifecycle strip-stop failed (exit=1): ", message)
        self.assertIn('"stage": "launcher"', message)
        self.assertNotIn("private arbitrary traceback", message)
        for invalid in ({**record, "stage": "other"}, {**record, "message": "x" * 513},
                        {**record, "message": "a\x00b"}, {**record, "exception_type": "SystemExit"},
                        {**record, "extra": 1}, {"exception_type": "RuntimeError"}):
            output = base64.b64encode(json.dumps({"strip_stop_error": invalid}).encode()).decode()
            with patch.object(actor, "command", side_effect=[{"pid": 10}, {**failed, "out-data": output}]):
                with self.assertRaises(RuntimeError) as caught:
                    actor.run("strip-stop", "a" * 32)
            self.assertEqual(str(caught.exception), "guest lifecycle strip-stop failed (exit=1)")


class OrcaObservationRetry(unittest.TestCase):
    def test_transient_guest_read_failure_is_retried_until_state_arrives(self):
        actual = {"enabled": True, "ready": True, "state": "active", "pid": 57, "owner": ":1.7",
                  "package": "orca 51.0-1"}
        agent = SimpleNamespace(run=unittest.mock.Mock(side_effect=[RuntimeError("bus not ready"), actual]))
        observations = []
        with patch.object(lane.time, "monotonic", side_effect=[0, 0, 1]), patch.object(lane.time, "sleep"):
            self.assertIs(lane.wait_for_orca_state(agent, True, observations), actual)
        self.assertEqual(agent.run.call_count, 2)
        self.assertEqual(observations, [actual])

    def test_missing_orca_package_fails_immediately(self):
        missing = {"enabled": False, "ready": False, "state": "disabled", "pid": 0, "owner": None,
                   "package": None}
        agent = SimpleNamespace(run=unittest.mock.Mock(return_value=missing))
        with patch.object(lane.time, "monotonic", return_value=0), patch.object(lane.time, "sleep"):
            with self.assertRaisesRegex(RuntimeError, "ships no distribution Orca package"):
                lane.wait_for_orca_state(agent, False, [])
        self.assertEqual(agent.run.call_count, 1)

    def test_repeated_guest_read_failure_still_times_out(self):
        agent = SimpleNamespace(run=unittest.mock.Mock(side_effect=RuntimeError("bus not ready")))
        observations = []
        with patch.object(lane.time, "monotonic", side_effect=[0, 0, 21]), patch.object(lane.time, "sleep"):
            with self.assertRaisesRegex(RuntimeError, "last observation error: RuntimeError"):
                lane.wait_for_orca_state(agent, True, observations)
        self.assertEqual(observations, [])


class OrcaActivationCleanup(unittest.TestCase):
    def test_reset_failure_keeps_observations_and_original_error(self):
        observations = [{"enabled": True, "ready": False, "pid": 57}]
        original = RuntimeError("original activation failure")
        actor = SimpleNamespace(run=lambda action: (_ for _ in ()).throw(RuntimeError("private reset output")))
        with tempfile.TemporaryDirectory() as out:
            with self.assertRaises(RuntimeError) as caught:
                try:
                    raise original
                finally:
                    lane.finish_orca_activation(actor, out, observations)
            self.assertIs(caught.exception, original)
            self.assertEqual(json.loads((Path(out) / "orca-activation.json").read_text()), observations)
            receipt = (Path(out) / "orca-activation-cleanup.json").read_text()
            self.assertNotIn("private", receipt)
            self.assertEqual(json.loads(receipt), {"primary_error_type": "RuntimeError",
                "cleanup_errors": [{"action": "orca-reset", "exception_type": "RuntimeError"}]})

    def test_reset_failure_without_activation_error_still_fails(self):
        actor = SimpleNamespace(run=lambda action: (_ for _ in ()).throw(RuntimeError("private output")))
        with tempfile.TemporaryDirectory() as out:
            with self.assertRaisesRegex(RuntimeError, "Orca activation cleanup failed"):
                lane.finish_orca_activation(actor, out, [])
            self.assertEqual(json.loads((Path(out) / "orca-activation.json").read_text()), [])

    def test_success_retains_observations_and_clean_reset_receipt(self):
        calls = []
        actor = SimpleNamespace(run=lambda action: calls.append(action))
        with tempfile.TemporaryDirectory() as out:
            lane.finish_orca_activation(actor, out, [])
            self.assertEqual(calls, ["orca-reset"])
            self.assertEqual(json.loads((Path(out) / "orca-activation-cleanup.json").read_text()),
                             {"primary_error_type": None, "cleanup_errors": []})

    def test_unwritable_evidence_does_not_replace_original_failure(self):
        original = RuntimeError("original failure")
        actor = SimpleNamespace(run=lambda action: None)
        with tempfile.TemporaryDirectory() as out:
            blocked = Path(out) / "not-a-directory"
            blocked.write_text("file")
            with self.assertRaises(RuntimeError) as caught:
                try:
                    raise original
                finally:
                    lane.finish_orca_activation(actor, str(blocked), [])
            self.assertIs(caught.exception, original)
            with self.assertRaisesRegex(RuntimeError, "orca-evidence-retention"):
                lane.finish_orca_activation(actor, str(blocked), [])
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


class ConstraintProofCleanup(unittest.TestCase):
    def test_original_error_survives_all_independent_cleanup_failures(self):
        calls = []
        def run(action):
            calls.append(action)
            raise RuntimeError("failed " + action)
        def restore(*arguments):
            calls.append("restore")
            raise RuntimeError("failed restoration")
        original = RuntimeError("original admission failure")
        with tempfile.TemporaryDirectory() as out, patch.object(lane, "restore_corner_mouse", side_effect=restore):
            with self.assertRaises(RuntimeError) as caught:
                try:
                    raise original
                finally:
                    lane.finish_constraint_proof(SimpleNamespace(run=run), object(), {}, out,
                        {"principal": None, "primary_error": {"message": str(original)}})
            self.assertIs(caught.exception, original)
            self.assertEqual(calls, ["constraint-quit", "restore", "constraint-log"])
            actual = json.loads((Path(out) / "hot-corner-constraints.json").read_text())
            self.assertIsNone(actual["principal"])
            self.assertEqual(actual["primary_error"]["message"], str(original))
            self.assertEqual([error["action"] for error in actual["cleanup_errors"]],
                             ["constraint-quit", "original-mouse-restoration", "constraint-log-retention"])

    def test_cleanup_only_failure_rejects_instead_of_qualifying(self):
        def run(action):
            if action == "constraint-quit":
                raise RuntimeError("original principal quit failed")
            return {"stderr": "original client log", "truncated": False}
        with tempfile.TemporaryDirectory() as out, patch.object(lane, "restore_corner_mouse", return_value={"verified": True}):
            with self.assertRaisesRegex(RuntimeError, "actual constraint cleanup failed"):
                lane.finish_constraint_proof(SimpleNamespace(run=run), object(), {}, out,
                    {"principal": {"pid": 42}, "primary_error": None})
            actual = json.loads((Path(out) / "hot-corner-constraints.json").read_text())
            self.assertIsNone(actual["primary_error"])
            self.assertEqual(actual["cleanup_errors"][0]["action"], "constraint-quit")
            self.assertTrue((Path(out) / "hot-corner-constraint-mouse-restoration.json").exists())
            self.assertTrue((Path(out) / "hot-corner-constraint-stderr.json").exists())

    def test_principal_quit_by_the_proof_is_not_quit_again(self):
        calls = []
        def run(action):
            calls.append(action)
            if action == "constraint-quit":
                raise RuntimeError("principal already gone")
            return {"stderr": "", "truncated": False}
        with tempfile.TemporaryDirectory() as out, patch.object(lane, "restore_corner_mouse", return_value={"verified": True}):
            lane.finish_constraint_proof(SimpleNamespace(run=run), object(), {}, out,
                {"principal": {"pid": 42}, "principal_quit": True, "primary_error": None})
            self.assertEqual(calls, ["constraint-log"])
            actual = json.loads((Path(out) / "hot-corner-constraints.json").read_text())
            self.assertEqual(actual["cleanup_errors"], [])
class PublicOrcaNavigation(unittest.TestCase):
    def focus_module(self):
        file = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-shell-focus"
        loader = importlib.machinery.SourceFileLoader("public_focus_policy", str(file))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        return module

    def test_native_button_role_alias_preserves_exact_public_focus_target(self):
        module = self.focus_module()
        tree = ast.parse(Path(module.__file__).read_text())
        observe = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "observe")
        role_assignment = next(n for n in ast.walk(observe) if isinstance(n, ast.Assign)
                               and any(isinstance(t, ast.Name) and t.id == "role" for t in n.targets))
        target = next(n for n in ast.walk(observe) if isinstance(n, ast.If)
                      and ast.dump(n.test) == ast.dump(ast.parse('name == "Disks" and role == "push button"', mode="eval").body))
        predicate = compile(ast.Expression(target.test), module.__file__, "eval")
        for native in ("button", "push button", "toggle button", "push button menu", "check box",
                       "frame", "entry", "link", "Button", "button ", "password text"):
            scope = {"canonical_role": module.canonical_role,
                     "accessibility_query": lambda method: method(),
                     "node": SimpleNamespace(get_role_name=lambda: native)}
            exec(compile(ast.Module(body=[role_assignment], type_ignores=[]), module.__file__, "exec"), scope)
            role = scope["role"]
            button = native in {"button", "push button"}
            self.assertEqual(eval(predicate, {"name": "Disks", "role": role}), button)
            self.assertFalse(eval(predicate, {"name": "private filename", "role": role}))
            if button:
                self.assertEqual(module.public_node("Disks", role, True, True, False),
                                 {"label": "Disks", "role": "push button", "focused": True, "active": False})
                self.assertFalse(module.public_node("Disks", role, True, False, False)["focused"])
                self.assertIsNone(module.public_node("Disks", role, False, True, False))
                self.assertIsNone(module.public_node("private filename", role, True, True, False))
            else:
                self.assertEqual(role, native, "unrelated roles are not reclassified")
        # Execute the observer's real role assignment/target predicate; no native
        # focus qualification is claimed by this vocabulary compatibility test.

    def test_focus_receipt_discards_private_names_roles_and_hidden_controls(self):
        module = self.focus_module()
        self.assertEqual(module.public_node("Search", "entry", True, True, False),
                         {"label": "Search", "role": "entry", "focused": True, "active": False})
        for name, role, showing in [("private password", "entry", True), ("Search", "password text", True),
                                     ("Search", "entry", False), ("private filename", "frame", True)]:
            self.assertIsNone(module.public_node(name, role, showing, True, True))
        tree = ast.parse(Path(module.__file__).read_text())
        # Default observation still has no text queries. Only the separately
        # admitted controlled-query helper may compare its fixed five characters.
        queries = {n.func.attr for fn in tree.body if isinstance(fn,ast.FunctionDef) and fn.name != "controlled_query"
                   for n in ast.walk(fn) if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute)}
        self.assertFalse(queries & {"get_text", "get_description", "get_value", "get_editable_text", "get_action", "do_action", "grab_focus"})
        observer = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "observe")
        hidden = next(n for n in ast.walk(observer) if isinstance(n, ast.If) and ast.dump(n.test) == ast.dump(ast.parse("depth and not showing", mode="eval").body))
        self.assertIsInstance(hidden.body[0], ast.Continue)

    def test_locked_guard_rejects_before_any_accessibility_tree_query(self):
        module = self.focus_module()
        tree = ast.parse(Path(module.__file__).read_text())
        observe = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "observe")
        guard = next(n for n in observe.body if isinstance(n, ast.If)
                     and isinstance(n.test, ast.Subscript) and isinstance(n.test.slice, ast.Constant)
                     and n.test.slice.value == "locked")
        scope = {"json": json, "state": SimpleNamespace(read_text=lambda: '{"locked": true}')}
        with self.assertRaisesRegex(RuntimeError, "never queried"):
            exec(compile(ast.Module(body=[guard], type_ignores=[]), module.__file__, "exec"), scope)
        guard_index = observe.body.index(guard)
        first_tree = next(i for i,n in enumerate(observe.body) if isinstance(n, ast.Assign)
                          and isinstance(n.value, ast.Call) and isinstance(n.value.func, ast.Name)
                          and n.value.func.id == "accessibility_query"
                          and isinstance(n.value.args[0], ast.Attribute) and n.value.args[0].attr == "get_desktop")
        self.assertLess(guard_index, first_tree)
        # Guard/query ordering policy only, never a genuine reader/privacy qualification.

    def test_all_principal_queries_share_lock_guard_and_dbus_deadline(self):
        module = self.focus_module()
        tree = ast.parse(Path(module.__file__).read_text())
        query = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "accessibility_query")
        calls = []
        def remaining():
            calls.append("guard")
            raise RuntimeError("locked")
        scope = {"remaining_budget": remaining, "Atspi": SimpleNamespace(set_timeout=lambda *args: None)}
        exec(compile(ast.Module(body=[query], type_ignores=[]), module.__file__, "exec"), scope)
        with self.assertRaisesRegex(RuntimeError, "locked"):
            scope["accessibility_query"](lambda: calls.append("private query"))
        self.assertEqual(calls, ["guard"])
        for n in ast.walk(tree):
            if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute):
                self.assertNotIn(n.func.attr, {"get_desktop", "get_child_count", "get_child_at_index", "get_process_id"})
        bus = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "bus_query")
        connection = SimpleNamespace(call_sync=lambda *args: calls.append(args[-2]) or "reply")
        scope = {"remaining_budget": lambda: 75, "Gio": SimpleNamespace(DBusCallFlags=SimpleNamespace(NONE=0))}
        exec(compile(ast.Module(body=[bus], type_ignores=[]), module.__file__, "exec"), scope)
        self.assertEqual(scope["bus_query"](connection, "bus", "path", "iface", "method", None, None), "reply")
        self.assertEqual(calls[-1], 75)
        # Source ordering/shared call budget only; synchronous GI connection setup
        # itself is not claimed to have an eight-second hard completion bound.

    def test_focus_query_distinguishes_timeout_setup_from_actual_gi_failure(self):
        module = self.focus_module()
        tree = ast.parse(Path(module.__file__).read_text())
        query = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "accessibility_query")
        for timeout_fails in (False, True):
            calls = []
            def timeout(*args):
                calls.append("timeout")
                if timeout_fails:
                    raise TypeError("private timeout data")
            def method(*args):
                calls.append("method")
                raise TypeError("private native data")
            scope = {"remaining_budget": lambda: 75, "Atspi": SimpleNamespace(set_timeout=timeout),
                     "FOCUS_OPERATION": "tree-state"}
            exec(compile(ast.Module(body=[query], type_ignores=[]), module.__file__, "exec"), scope)
            with self.assertRaises(TypeError):
                scope["accessibility_query"](method)
            self.assertEqual(scope["FOCUS_OPERATION"], "atspi-timeout" if timeout_fails else "tree-state")
            self.assertEqual(calls, ["timeout"] if timeout_fails else ["timeout", "method"])
        # Actual helper control flow with injected failures, not a native GI claim.

    def test_accessibility_peer_credentials_require_original_owner_pid_and_uid(self):
        module = self.focus_module()
        tree = ast.parse(Path(module.__file__).read_text())
        credentials = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "credentials")
        refusal = next(n for n in credentials.body if isinstance(n, ast.If))
        predicate = compile(ast.Expression(refusal.test), module.__file__, "eval")
        values = {"GetNameOwner": ":1.27", "GetConnectionUnixProcessID": 933, "GetConnectionUnixUser": 1000}
        scope = {"values": values, "owner": ":1.27", "pid": 933, "uid": 1000}
        self.assertFalse(eval(predicate, scope))
        for key, invalid in (("GetNameOwner", ":1.28"), ("GetConnectionUnixProcessID", 934), ("GetConnectionUnixUser", 0)):
            self.assertTrue(eval(predicate, {**scope, "values": {**values, key: invalid}}))



    def focus_mode_tree(self, mode):
        """Execute the actual traversal with public controls and private banner bait."""
        module = self.focus_module()
        tree = ast.parse(Path(module.__file__).read_text())
        observe = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "observe")
        traversal = next(n for n in observe.body if isinstance(n, ast.While))
        calls = []
        class Node:
            def __init__(self, key, role, name, children=()):
                self.key, self.role, self.name, self.children = key, role, name, children
                self.path = f"/org/gtk/a11y/{key}"
            def clear_cache(self):
                pass
            def get_state_set(self):
                return SimpleNamespace(contains=lambda flag: flag in {"showing", "sensitive", "focused"})
            def get_role_name(self):
                return self.role
            def get_name(self):
                calls.append((self.key, "name"))
                if mode == "notification-banner" and self.key in {"title", "body", "text"}:
                    raise AssertionError("notification content must never be queried")
                return self.name
            def get_child_count(self):
                return len(self.children)
            def get_child_at_index(self, index):
                return self.children[index]
            def get_component_iface(self):
                calls.append((self.key, "component"))
                return self
            def get_text_iface(self):
                raise AssertionError("no mode in this traversal may query text")
        banner = Node("banner", "frame", "Notifications", [
            Node("title", "label", "private notification title"),
            Node("body", "label", "private notification body"),
            Node("text", "text", "private text buffer"),
            Node("close", "button", "Close")])
        countdown = "The system will restart automatically in 60 seconds"
        app = Node("app", "application", "private application name", [
            banner, Node("countdown", "label", countdown),
            Node("restart", "button", "Restart…"), Node("search", "entry", "Search")])
        scope = {**vars(module), "nodes": [], "pending": [(app, 0, False)], "visited": 0,
                 "notification_frames": [], "notification_closes": [], "search_entries": [],
                 "target": {"showing": 0, "focused": 0, "present": 0}, "focused_roles": [],
                 "controlled": False, "end_session": mode == "end-session", "logout_name": None,
                 "notification": mode == "notification-banner", "fixture_control": False, "deadline": 8,
                 "time": SimpleNamespace(monotonic=lambda: 0), "unlocked": lambda: None,
                 "accessibility_query": lambda method, *args: method(*args),
                 "Atspi": SimpleNamespace(
                     StateType=SimpleNamespace(SHOWING="showing", FOCUSED="focused",
                                               ACTIVE="active", SENSITIVE="sensitive"),
                     CoordType=SimpleNamespace(WINDOW="window"),
                     Component=SimpleNamespace(get_extents=lambda node, coord:
                                               SimpleNamespace(x=10, y=20, width=30, height=40)))}
        exec(compile(ast.Module(body=[traversal], type_ignores=[]), module.__file__, "exec"), scope)
        return scope, calls, countdown

    def test_default_traversal_never_queries_countdown_or_retains_notification_ui(self):
        scope, calls, countdown = self.focus_mode_tree(None)
        self.assertEqual([node["label"] for node in scope["nodes"]], ["Search"])
        self.assertNotIn(("countdown", "name"), calls)
        self.assertEqual(scope["notification_frames"], [])
        self.assertEqual(scope["notification_closes"], [])
        self.assertNotIn(countdown, json.dumps(scope["nodes"]))


    def test_end_session_traversal_keeps_countdown_without_notification_receipts(self):
        scope, calls, countdown = self.focus_mode_tree("end-session")
        self.assertEqual([node["label"] for node in scope["nodes"]], ["Search", "Restart…", countdown])
        self.assertIn(("countdown", "name"), calls)
        self.assertFalse(any(query == "component" for key, query in calls))
        self.assertEqual(scope["notification_frames"], [])
        self.assertEqual(scope["notification_closes"], [])
        for private in ("private", "Notifications", "Close"):
            self.assertNotIn(private, json.dumps(scope["nodes"]))
        # Injected-tree policy coverage only, not native AT-SPI or VM qualification.

    def test_notification_traversal_names_the_close_instance_never_the_content(self):
        # The strip gate tells queued banners apart by the Close widget's
        # accessible path (marlin-vm run 44442598008), never by their text.
        scope, calls, _ = self.focus_mode_tree("notification-banner")
        self.assertEqual(scope["notification_frames"], [[10, 20, 30, 40]])
        self.assertEqual(scope["notification_closes"],
                         [{"rect": [10, 20, 30, 40], "focused": True, "path": "/org/gtk/a11y/close"}])
        self.assertNotIn("private", json.dumps(scope["notification_closes"]))
        # Injected-tree policy coverage only, not native AT-SPI or VM qualification.

    def test_public_speech_tokens_never_retain_arbitrary_presenter_text(self):
        entries = [{"kind": "speech", "text": "Search entry private trailing text"},
                   {"kind": "speech", "text": "Take Screenshot button"},
                   {"kind": "interrupt"}, {"kind": "speech", "text": "research private"}]
        self.assertEqual(lane.public_speech_tokens(entries), ["search", "take screenshot"])
        self.assertEqual(lane.public_speech_tokens([{ "kind": "speech", "text": "private filename"}]), [])
        with self.assertRaises(RuntimeError):
            lane.public_speech_tokens(["private malformed payload"])

    def test_public_capture_rejects_triggers_outside_original_pcm_window(self):
        start, end, before, after = OrcaPublicWindow().receipts()
        start["receipt"].update(started_monotonic=10.0, ready_monotonic=10.5)
        for first, last in ((10.4, 11.0), (11.0, 10.9), (13.9, 14.0), (14.1, 14.2)):
            before["guest_monotonic"] = first; after["guest_monotonic"] = last
            with self.subTest(first=first, last=last), self.assertRaises(RuntimeError):
                lane.require_public_speech_window(start, end, before, after, 96000)

    def tab_preparation(self, observations):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        helper = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef)
                      and n.name == "prepare_public_tab_capture")
        keys = []
        def public_focus():
            value = next(observations)
            if isinstance(value, Exception):
                raise value
            return {"focus": {"public_controls": value}}
        scope = {"qmp": SimpleNamespace(keys=lambda *chord: keys.append(chord)),
                 "public_focus": public_focus}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(file), "exec"), scope)
        return scope[helper.name], keys

    def test_screenshot_route_requires_exact_label_role_focus_and_reverse_departure(self):
        target = {"label": "Take Screenshot", "role": "push button", "focused": True}
        observations = [[{**target, "label": "Mute"}], [{**target, "role": "slider"}],
                        [{**target, "focused": False}], [target], [{**target, "label": "Settings"}]]
        prepare, keys = self.tab_preparation(iter(observations))
        prepare("Take Screenshot", "push button")
        self.assertEqual(keys, [("tab",)] * 4 + [("shift", "tab")])

    def test_screenshot_route_goes_round_the_menu_when_it_opens_on_the_target(self):
        target = {"label": "Take Screenshot", "role": "push button", "focused": True}
        prepare, keys = self.tab_preparation(iter([[]] * 20 + [[target], []]))
        prepare("Take Screenshot", "push button")
        self.assertEqual(keys, [("tab",)] * 21 + [("shift", "tab")])

    def test_screenshot_route_stays_bounded_and_rejects_failed_departure(self):
        prepare, keys = self.tab_preparation(iter([[]] * 48))
        with self.assertRaisesRegex(RuntimeError, "bounded physical Tab"):
            prepare("Take Screenshot", "push button")
        self.assertEqual(keys, [("tab",)] * 48)
        target = {"label": "Take Screenshot", "role": "push button", "focused": True}
        prepare, keys = self.tab_preparation(iter([[target], [target]]))
        with self.assertRaisesRegex(RuntimeError, "reverse Tab"):
            prepare("Take Screenshot", "push button")
        self.assertEqual(keys, [("tab",), ("shift", "tab")])

    def test_screenshot_route_preserves_original_identity_refusal(self):
        original = RuntimeError("public navigation changed original reader/shell authority")
        prepare, keys = self.tab_preparation(iter([original]))
        with self.assertRaises(RuntimeError) as raised:
            prepare("Take Screenshot", "push button")
        self.assertIs(raised.exception, original)
        self.assertEqual(keys, [("tab",)])

    def test_screenshot_speech_capture_has_one_physical_tab_and_exact_target(self):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        focus = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef)
                     and n.name == "focus_screenshot")
        keys, targets = [], []
        scope = {"qmp": SimpleNamespace(keys=lambda *chord: keys.append(chord)),
                 "public_focus": lambda label: targets.append(label) or "exact receipt"}
        exec(compile(ast.Module(body=[focus], type_ignores=[]), str(file), "exec"), scope)
        self.assertEqual(scope[focus.name](), "exact receipt")
        self.assertEqual(keys, [("tab",)])
        self.assertEqual(targets, ["Take Screenshot"])
        capture = next(n for n in ast.walk(tree) if isinstance(n, ast.Call)
                       and isinstance(n.func, ast.Name) and n.func.id == "public_capture"
                       and ast.literal_eval(n.args[0]) == "orca-quick-settings-screenshot")
        self.assertEqual([ast.unparse(arg) for arg in capture.args[1:]],
                         ["'take screenshot'", "focus_screenshot"])

    def test_navigation_actions_are_physical_and_capture_failure_always_closes(self):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        capture = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "public_capture")
        guard = next(n for n in capture.body if isinstance(n, ast.Try) and n.finalbody)
        calls = []
        class Agent:
            def run(self, action):
                calls.append(action)
                return {}
        original = RuntimeError("original public focus failure")
        def action(): raise original
        scope = {"agent": Agent(), "action": action, "primary": None, "cleanup_error": None,"stage":"trigger-before"}
        exec(compile(ast.Module(body=[guard], type_ignores=[]), str(file), "exec"), scope)
        self.assertIs(scope["primary"], original)
        self.assertIn("orca-speech-end", calls)
        # focus_result: GNOME 51's Shift+Tab from the search entry (#1516).
        for name, chord in (("open_search", ("meta_l",)), ("focus_result", ("shift", "tab")), ("open_quick", ("meta_l", "s"))):
            helper = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == name)
            call = next(n for n in ast.walk(helper) if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute) and n.func.attr == "keys")
            self.assertEqual(tuple(ast.literal_eval(arg) for arg in call.args), chord)
        # Actual source contracts/fault ordering only; the genuine VM must still qualify navigation.


class SearchResultFocus(unittest.TestCase):
    """GNOME 51's search keynav (#1516): Shift+Tab from the entry reaches
    the last result and walks back to Disks; other failures still raise."""

    def focus_result(self, outcomes):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        helper = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "focus_result")
        keys, timeouts = [], []
        def public_focus(label, controlled=False, timeout=8):
            timeouts.append(timeout)
            outcome = next(outcomes)
            if isinstance(outcome, Exception):
                raise outcome
            return outcome
        scope = {"qmp": SimpleNamespace(keys=lambda *chord: keys.append(chord)), "public_focus": public_focus}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(file), "exec"), scope)
        return scope["focus_result"], keys, timeouts

    def test_walks_back_until_disks_has_focus(self):
        missed = RuntimeError("original public shell control did not receive physical keyboard focus")
        focus, keys, timeouts = self.focus_result(iter([missed, "disks receipt"]))
        self.assertEqual(focus(), "disks receipt")
        self.assertEqual(keys, [("shift", "tab")] * 2)
        self.assertEqual(timeouts, [2.5, 2.5])

    def test_authority_change_and_exhaustion_raise(self):
        authority = RuntimeError("public navigation changed the original reader/shell authority")
        focus, keys, _ = self.focus_result(iter([authority]))
        with self.assertRaises(RuntimeError) as raised:
            focus()
        self.assertIs(raised.exception, authority)
        self.assertEqual(len(keys), 1)
        missed = RuntimeError("original public shell control did not receive physical keyboard focus")
        focus, keys, timeouts = self.focus_result(iter([missed] * 4))
        with self.assertRaises(RuntimeError):
            focus()
        self.assertEqual(len(keys), 4)
        self.assertEqual(timeouts, [2.5, 2.5, 2.5, 8])


class LifecyclePostNavigationBaseline(unittest.TestCase):
    def policy(self):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        helpers = [next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == name)
                   for name in ("same_apps", "same_apps_after_navigation")]
        scope = {}
        exec(compile(ast.Module(body=helpers, type_ignores=[]), str(file), "exec"), scope)
        return scope

    def receipts(self):
        before = {"session": {"Id": "1", "User": "1000", "VTNr": "1"}, "state": {"windows": [
            {"id": 1, "app_id": "org.gnome.DiskUtility", "rect": [1, 2, 3, 4], "workspace": 0},
            {"id": 2, "app_id": "org.gnome.SystemMonitor", "rect": [5, 6, 7, 8], "workspace": 0}]},
            "processes": [{"executable": "tuna-compositor", "pid": 10, "uid": 1000, "start_ticks": 100},
                          {"executable": "tuna-shell-gtk", "pid": 11, "uid": 1000, "start_ticks": 101}]}
        after = json.loads(json.dumps(before))
        after["state"]["windows"].reverse()
        return before, after

    def test_only_pre_lifecycle_stack_order_may_change(self):
        policy = self.policy()
        before, after = self.receipts()
        self.assertTrue(policy["same_apps_after_navigation"](before, after))
        self.assertFalse(policy["same_apps"](before, after))
        self.assertTrue(policy["same_apps"](after, after))

    def test_replaced_missing_duplicate_or_mutated_windows_fail(self):
        policy = self.policy()
        for change in (lambda w: w.pop(), lambda w: w.append(w[0]),
                       lambda w: w[0].update(id=3), lambda w: w[0].update(id=True),
                       lambda w: w[0].update(app_id="other"), lambda w: w[0].update(workspace=1),
                       lambda w: w[0].update(rect=[1, 2, 3, 5])):
            before, after = self.receipts()
            change(after["state"]["windows"])
            self.assertFalse(policy["same_apps_after_navigation"](before, after))

    def test_original_process_pid_uid_start_ticks_and_shell_stay_required(self):
        policy = self.policy()
        for field, value in (("pid", 12), ("uid", 0), ("start_ticks", 102)):
            before, after = self.receipts()
            after["processes"][1][field] = value
            self.assertFalse(policy["same_apps_after_navigation"](before, after))
        before, after = self.receipts()
        after["processes"].pop()
        self.assertFalse(policy["same_apps_after_navigation"](before, after))

    def test_original_session_identity_stays_required(self):
        before, after = self.receipts()
        after["session"]["Id"] = "2"
        self.assertFalse(self.policy()["same_apps_after_navigation"](before, after))



class ControlledOverviewDiagnostic(unittest.TestCase):
    def module(self):
        path=Path(lane.__file__).parents[1]/"packaging/marlin/vm-lane/tuna-vm-shell-focus"
        loader=importlib.machinery.SourceFileLoader("controlled_search_policy",str(path))
        spec=importlib.util.spec_from_loader(loader.name,loader)
        module=importlib.util.module_from_spec(spec);loader.exec_module(module)
        return module

    def test_actual_controlled_query_requires_unique_entry_and_five_characters(self):
        module=self.module();calls=[]
        class Text:
            def get_character_count(self):calls.append("count");return count
            def get_text(self,start,end):calls.append((start,end));return value
        class Entry:
            def get_text_iface(self):calls.append("interface");return Text()
        entry=Entry()
        query=lambda method,*args:method(*args)
        for entries in ([],[entry,entry]):
            self.assertIsNone(module.controlled_query(entries,query,Text));self.assertEqual(calls,[])
        for count,value,expected in ((0,"private",False),(6,"private",False),(True,"private",False),(5.0,"private",False),(5,"disks",True),(5,"other",False)):
            calls.clear();self.assertIs(module.controlled_query([entry],query,Text),expected)
            self.assertEqual(calls,["interface","count"]+([(0,5)] if type(count) is int and count==5 else []))

    def test_controlled_query_uses_text_interface_despite_accessible_getter_collision(self):
        module = self.module()
        calls = []
        class Accessible:
            def get_text_iface(self):
                calls.append("interface")
                return self
            def get_text(self):
                raise AssertionError("deprecated Accessible interface getter must not be called")
        class Text:
            @staticmethod
            def get_character_count(obj):
                self.assertIs(obj, entry)
                calls.append("count")
                return 5
            @staticmethod
            def get_text(obj, start, end):
                self.assertIs(obj, entry)
                calls.append((start, end))
                return "disks"
        entry = Accessible()
        # This is the actual Python name collision, not a native GI execution.
        with self.assertRaises(TypeError):
            entry.get_text(0, 5)
        self.assertTrue(module.controlled_query([entry], lambda method, *args: method(*args), Text))
        self.assertEqual(calls, ["interface", "count", (0, 5)])
        tree = ast.parse(Path(module.__file__).read_text())
        invocation = next(n for n in ast.walk(tree) if isinstance(n, ast.Call)
                          and isinstance(n.func, ast.Name) and n.func.id == "controlled_query")
        self.assertEqual(ast.unparse(invocation.args[2]), "Atspi.Text")
        # The original uniquely identified Search/five-character guards remain mandatory.

    def catalog(self,changes=None,replaced=False):
        module=self.module()
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/"receipt";uid=os.getuid()
            mapped=SimpleNamespace(st_dev=7,st_ino=9,st_uid=0,st_mode=0o100444,st_size=200,
                                   st_mtime_ns=2000000003,st_ctime_ns=4000000005)
            row={"schema":1,"pid":34,"uid":uid,"start_ticks":57,"executed_key":list(module.executable_key(mapped)),
                 "sequence":1,"sampled_monotonic_ns":100000000000,"known_query_matches":True,
                 "expected_catalog_count":1,"expected_label_matches":True,"expected_ranked_count":1,
                 "rendered_target_count":1,"search_window_visible":True,"results_container_visible":True,"controlled_source_provenance":True,"authentication_boundary":False}
            row.update(changes or {});path.write_text(json.dumps(row));path.chmod(0o600)
            old_stat=os.fstat;count=0
            def fstat(fd):
                nonlocal count
                value=old_stat(fd);count+=1
                if count==2 and replaced:
                    path.rename(path.with_name("original"));path.write_text('{}');path.chmod(0o600)
                return value
            module.pathlib=SimpleNamespace(Path=lambda name:SimpleNamespace(lstat=lambda:mapped)
                              if name=="/usr/bin/tuna-shell-gtk" else path)
            module.os=SimpleNamespace(open=os.open,fdopen=os.fdopen,fstat=fstat,
                stat=lambda name:mapped,readlink=lambda name:"/usr/bin/tuna-shell-gtk",
                O_RDONLY=os.O_RDONLY,O_NOFOLLOW=os.O_NOFOLLOW,O_NONBLOCK=os.O_NONBLOCK)
            module.time=SimpleNamespace(monotonic_ns=lambda:100000000001)
            return module.catalog_receipt(34,uid,57)

    def test_actual_catalog_receipt_keeps_original_fd_and_cached_source_scope(self):
        value=self.catalog();self.assertEqual(value["sample"]["expected_catalog_count"],1)
        self.assertEqual(value["sample_scope"],"original-show-results")
        self.assertEqual(len(value["fd_receipt"]["sha256"]),64)
        self.assertIs(value["authentication_boundary"],False)

    def test_actual_catalog_rejects_private_unknown_fields_changed_principal_and_expiry(self):
        for changes in ({"message":"private"},{"pid":35},{"uid":True},{"start_ticks":58},
                        {"known_query_matches":False},{"expected_catalog_count":True},
                        {"expected_ranked_count":7},{"rendered_target_count":0},
                        {"search_window_visible":1},{"results_container_visible":"private"},
                        {"expected_catalog_count":2},{"executed_key":[1]*9},
                        {"sampled_monotonic_ns":100000000002},{"sampled_monotonic_ns":1},
                        {"authentication_boundary":True},{"controlled_source_provenance":False}):
            with self.subTest(fields=list(changes)),self.assertRaises(ValueError):self.catalog(changes)
        with self.assertRaises(ValueError):self.catalog(replaced=True)

    def test_controlled_shell_replacement_or_lock_refuses_before_observer_rpc(self):
        from contextlib import redirect_stdout
        path=Path(lane.__file__).parents[1]/"packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree=ast.parse(path.read_text())
        fn=next(n for n in tree.body if isinstance(n,ast.FunctionDef) and n.name=="shell_navigation_focus")
        consts=[n for n in tree.body if isinstance(n,ast.Assign) and any(isinstance(t,ast.Name)
                and t.id in {"FOCUS_ERROR_TYPES","FOCUS_STAGES","FOCUS_OPERATIONS"} for t in n.targets)]
        calls=[]
        for locked in (True,False):
            scope={"orca_observation":lambda:{"ready":True,"state":"active"},"json":json,
                   "STATE":SimpleNamespace(read_text=lambda:json.dumps({"locked":locked})),
                   "inventory":lambda:{"processes":[{"executable":"tuna-shell-gtk","uid":1000,"pid":35,"start_ticks":58}]},
                   "OWNER":SimpleNamespace(pw_uid=1000),"call":lambda *args,**kw:calls.append(args),
                   "subprocess":subprocess}
            exec(compile(ast.Module(body=[fn]+consts,type_ignores=[]),str(path),"exec"),scope)
            stream=io.StringIO()
            with redirect_stdout(stream):
                with self.assertRaises(SystemExit) as exited:
                    scope["shell_navigation_focus"]("shell",34,57,controlled=True)
            self.assertEqual(exited.exception.code,1)
            self.assertEqual(json.loads(stream.getvalue()),
                             {"focus_error_type":"RuntimeError","focus_stage":"reader-principal"})
            self.assertEqual(calls,[])

    def test_finite_host_summary_discards_private_or_oversized_values(self):
        good={"known_query_matches":True,"Disks_result":{"present":1,"showing":1,"focused":0},"focused_role_classes":["other"]}
        self.assertEqual(lane.safe_navigation_diagnostic(good),good)
        for value in (dict(good,message="private"),dict(good,known_query_matches="private"),
                      dict(good,Disks_result={"present":True,"showing":1,"focused":0}),
                      dict(good,focused_role_classes=["private"]),dict(good,focused_role_classes=["other"]*513)):
            self.assertIsNone(lane.safe_navigation_diagnostic(value))

    def test_actual_capture_finite_stage_preserves_primary_and_owned_end(self):
        tree=ast.parse(Path(lane.__file__).read_text());fn=next(n for n in ast.walk(tree) if isinstance(n,ast.FunctionDef) and n.name=="public_capture")
        calls=[];original=RuntimeError("private focus error")
        class Agent:
            def run(self,name,*args):calls.append(name);return {}
        def action():raise original
        with tempfile.TemporaryDirectory() as out:
            scope={"agent":Agent(),"os":os,"json":json,"evidence":out,"navigation":[],
                   "safe_navigation_diagnostic":lane.safe_navigation_diagnostic}
            exec(compile(ast.Module(body=[fn],type_ignores=[]),"actual-public-capture","exec"),scope)
            with self.assertRaises(RuntimeError) as error:scope["public_capture"]("orca-overview-result","disks",action)
            self.assertIs(error.exception,original)
            self.assertEqual(calls,["orca-speech-start","orca-speech-trigger","orca-speech-end"])
            data=json.loads((Path(out)/"orca-overview-result-failure.json").read_text())
            self.assertEqual(data["primary_stage"],"action-focus");self.assertIsNone(data["cleanup_stage"])
            self.assertNotIn("private",json.dumps(data))


class OrcaLifecycleAuthority(unittest.TestCase):
    def test_presenter_setup_attempt_and_reservation_failures_use_original_cleanup(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        main = next(node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name == "main")
        setup = next(node for node in ast.walk(main) if isinstance(node, ast.Try)
                     and any(isinstance(item, ast.Assign) and isinstance(item.value, ast.Call)
                             and isinstance(item.value.func, ast.Name) and item.value.func.id == "reserve_recording"
                             for item in node.body))
        cleanups, calls = [], []
        primary = lane.subprocess.TimeoutExpired(["busctl", "hidden-token"], 15)
        def rpc(*args, **kwargs):
            calls.append(args)
            raise primary
        def cleanup(recording, token, unit_started, presenter_started):
            cleanups.append((recording["owner"], presenter_started))
            return {"unit_departed": True, "presenter_closed": True, "errors": []}
        def failed(error, receipt): raise error
        scope = {"reserve_recording": lambda: (9, {"ino": 1}), "create_evidence": lambda *args: {"ino": 2},
                 "OWNER": SimpleNamespace(pw_uid=1000, pw_gid=1000), "pcm": "pcm", "log": "log",
                 "actual": {"owner": ":1.724"}, "unit": "original-unit", "selection": {}, "token": "hidden-token",
                 "call": rpc, "cleanup_speech": cleanup, "fail_speech": failed,
                 "unit_started": False, "presenter_started": False, "recorder": None, "reservation": None,
                 "file_identity": lambda info: {"ino": 1},
                 "RECORDING_STATE": SimpleNamespace(lstat=lambda: None, unlink=lambda: None),
                 "os": SimpleNamespace(close=lambda fd: None)}
        with self.assertRaises(lane.subprocess.TimeoutExpired) as error:
            exec(compile(ast.Module(body=[setup], type_ignores=[]), str(source), "exec"), scope)
        self.assertIs(error.exception, primary)
        self.assertEqual(cleanups, [(":1.724", True)])
        self.assertEqual(calls[0][6], "SetLogFileForTesting")
        calls.clear(); cleanups.clear()
        def occupied(): raise FileExistsError()
        scope.update(reserve_recording=occupied, reservation=None, presenter_started=False)
        with self.assertRaises(FileExistsError):
            exec(compile(ast.Module(body=[setup], type_ignores=[]), str(source), "exec"), scope)
        self.assertEqual(calls, [])
        self.assertEqual(cleanups, [(":1.724", False)])
        # Actual source ordering/fault policy only; no genuine Orca RPC qualification.

    def test_speech_failure_exits_without_token_bearing_exception_traceback(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helpers = [node for node in tree.body if isinstance(node, ast.FunctionDef)
                   and node.name in {"speech_error_type", "fail_speech"}]
        scope = {"json": json, "subprocess": lane.subprocess}
        exec(compile(ast.Module(body=helpers, type_ignores=[]), str(source), "exec"), scope)
        error = lane.subprocess.CalledProcessError(1, ["busctl", "hidden-token"], stderr="private-presenter")
        with patch("sys.stdout", new_callable=io.StringIO) as out:
            with self.assertRaises(SystemExit) as exit_error:
                scope["fail_speech"](error, {"unit_departed": True, "presenter_closed": True, "errors": []})
        self.assertEqual(exit_error.exception.code, 1)
        self.assertTrue(exit_error.exception.__suppress_context__)
        output = out.getvalue()
        self.assertNotIn("hidden-token", output)
        self.assertNotIn("private-presenter", output)
        self.assertEqual(json.loads(output)["orca_speech_error"]["returncode"], 1)

    def test_recorder_collection_requires_exact_properties_and_original_departure(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helper = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                      and node.name == "recorder_unit_departure")
        scope = {}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(source), "exec"), scope)
        observe = scope["recorder_unit_departure"]
        loaded = "LoadState=loaded\nActiveState=inactive\nMainPID=0\n"
        collected = "LoadState=not-found\nActiveState=inactive\nMainPID=0\n"
        self.assertEqual(observe(0, 0, loaded, True)["properties"]["LoadState"], "loaded")
        self.assertEqual(observe(5, 4, collected, True)["stop_returncode"], 5)
        for stop, show, output, departed in [
                (0, 0, loaded.replace("inactive", "active"), True),
                (0, 0, loaded.replace("MainPID=0", "MainPID=42"), True),
                (5, 0, loaded, True), (0, 1, loaded, True),
                (5, 1, collected, True), (5, 4, collected, False), (5, 4, collected, None),
                (0, 0, loaded, False), (0, 0, "", True),
                (0, 0, collected + "Private=secret\n", True),
                (0, 0, collected + "MainPID=0\n", True),
                (0, 0, "LoadState=not-found\n", True), (True, 0, loaded, True),
                (0, 0, loaded.replace("loaded", "failed"), True)]:
            with self.subTest(output=output, departed=departed), self.assertRaises(RuntimeError):
                observe(stop, show, output, departed)
        # Synthetic systemd property policy only; actual installed VM output remains mandatory.

    def test_recorder_departure_distinguishes_original_from_recycled_pid(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helper = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                      and node.name == "original_recorder_departed")
        ticks = 123
        def text(): return "123 (pw-record) " + " ".join(["0"] * 19 + [str(ticks)])
        scope = {}
        class Proc:
            def __truediv__(self, name): return SimpleNamespace(read_text=text)
        scope["pathlib"] = SimpleNamespace(Path=lambda path: Proc())
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(source), "exec"), scope)
        original = {"pid": 123, "start_ticks": 123, "uid": 1000}
        self.assertFalse(scope["original_recorder_departed"](original))
        ticks = 456
        self.assertTrue(scope["original_recorder_departed"](original))
        def vanished(): raise FileNotFoundError()
        text = vanished
        self.assertTrue(scope["original_recorder_departed"](original))
        # Kernel observation policy only, not a genuine recorder lifetime receipt.

    def test_speech_failure_schema_rejects_private_or_unbounded_fields(self):
        source = Path(__file__).resolve().parent / "vm_guest_agent.py"
        tree = ast.parse(source.read_text())
        helper = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                      and node.name == "speech_failure_diagnostic")
        scope = {"json": json, "base64": base64, "binascii": __import__("binascii")}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(source), "exec"), scope)
        decode = scope["speech_failure_diagnostic"]
        valid = {"exception_type": "RuntimeError", "cleanup": {"unit_departed": True,
                 "presenter_closed": False, "errors": [{"stage": "owned_presenter_close",
                 "exception_type": "CalledProcessError", "returncode": 1}]}}
        def encode(value): return base64.b64encode(json.dumps({"orca_speech_error": value}).encode()).decode()
        self.assertEqual(decode(encode(valid)), valid)
        self.assertEqual(decode(encode({**valid, "returncode": 1}))["returncode"], 1)
        for code in (True, 256, "private"):
            self.assertIsNone(decode(encode({**valid, "returncode": code})))
        for bad in [None, "x" * 5465, base64.b64encode(b"\xff").decode(), "not-base64"]:
            self.assertIsNone(decode(bad))
        import copy
        for field, value in [("stage", "private-token"), ("stderr", "private-presenter-text"),
                             ("returncode", 256), ("returncode", True), ("exception_type", "private-message")]:
            invalid = copy.deepcopy(valid)
            invalid["cleanup"]["errors"][0][field] = value
            self.assertIsNone(decode(encode(invalid)))
        invalid = copy.deepcopy(valid)
        invalid["cleanup"]["errors"] *= 4
        self.assertIsNone(decode(encode(invalid)))
        self.assertIsNone(decode(encode({**valid, "argv": "private"})))

    def test_owned_speech_cleanup_retains_both_failures_without_command_data(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helpers = [node for node in tree.body if isinstance(node, ast.FunctionDef)
                   and node.name in {"speech_error_type", "cleanup_speech"}]
        calls = []
        def failed(*args, **kwargs):
            calls.append(args)
            raise lane.subprocess.CalledProcessError(1, args, stderr="private token/presenter content")
        scope = {"call": failed, "subprocess": lane.subprocess, "stop_recording_unit": lambda recording: failed("systemctl", "--user", "stop", recording["unit"])}
        exec(compile(ast.Module(body=helpers, type_ignores=[]), str(source), "exec"), scope)
        result = scope["cleanup_speech"]({"unit": "original-owned-unit", "owner": ":1.724"}, "hidden-token")
        self.assertEqual([item["stage"] for item in result["errors"]], ["owned_unit_stop", "owned_presenter_close"])
        self.assertFalse(result["unit_departed"])
        self.assertFalse(result["presenter_closed"])
        self.assertEqual(calls[0][3], "original-owned-unit")
        self.assertEqual(calls[1][3], ":1.724")
        self.assertNotIn("private", json.dumps(result))
        self.assertNotIn("hidden-token", json.dumps(result))
        # Fault injection verifies authority and error privacy; no live systemd/presenter proof.

    def test_speech_end_always_cleans_up_before_original_failure_is_raised(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        main = next(node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name == "main")
        guard = next(node for node in ast.walk(main) if isinstance(node, ast.Try)
                     and any(isinstance(item, ast.Assign) and any(isinstance(t, ast.Name) and t.id == "cleanup"
                         for t in item.targets) for item in node.finalbody))
        cleaned = []
        primary = RuntimeError("original observation failed")
        def selection(*args): raise primary
        scope = {"speech_selection": selection, "orca_observation": lambda: {}, "recording": {}, "token": "hidden",
                 "cleanup_speech": lambda *args: cleaned.append(True) or {"errors": []}, "primary": None,
                 "pathlib": SimpleNamespace(Path=lambda *args: SimpleNamespace(read_text=lambda: "hidden")), "RUNTIME": "/run/test"}
        exec(compile(ast.Module(body=[guard], type_ignores=[]), str(source), "exec"), scope)
        self.assertIs(scope["primary"], primary)
        self.assertEqual(cleaned, [True])
        # Fault injection verifies cleanup ordering; no genuine runtime/audio qualification.

    def test_recording_read_pins_original_nofollow_file_and_bounds(self):
        import os
        import stat
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        names = {"file_identity", "create_evidence", "read_evidence"}
        helpers = [node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name in names]
        scope = {"os": os, "stat": stat}
        exec(compile(ast.Module(body=helpers, type_ignores=[]), str(source), "exec"), scope)
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "capture"
            identity = scope["create_evidence"](path, os.getuid(), os.getgid())
            self.assertEqual(identity["mode"], 0o600)
            path.write_bytes(b"actual bounded bytes")
            self.assertEqual(scope["read_evidence"](path, identity, 64), b"actual bounded bytes")
            with self.assertRaisesRegex(RuntimeError, "bound"):
                scope["read_evidence"](path, identity, 4)
            with self.assertRaises(FileExistsError):
                scope["create_evidence"](path, os.getuid(), os.getgid())
            path.chmod(0o644)
            with self.assertRaisesRegex(RuntimeError, "identity changed"):
                scope["read_evidence"](path, identity, 64)
            path.chmod(0o600)
            original = path.with_suffix(".original")
            path.rename(original)
            path.write_bytes(b"replacement")
            with self.assertRaisesRegex(RuntimeError, "identity changed"):
                scope["read_evidence"](path, identity, 64)
            path.unlink()
            path.symlink_to(original)
            with self.assertRaises(OSError):
                scope["read_evidence"](path, identity, 64)
        # Actual filesystem authority policy; no claim of live recorder or audio qualification.

    def test_recording_graph_requires_original_sink_serial_and_directional_ports(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helper = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                      and node.name == "require_sink_graph")
        scope = {}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(source), "exec"), scope)
        sink = {"id": 1, "type": "PipeWire:Interface:Node", "props": {"object.serial": 20}}
        synth = {"id": 2, "type": "PipeWire:Interface:Node", "props": {"object.serial": 21}}
        objects = [sink, synth,
                   {"id": 3, "type": "PipeWire:Interface:Port", "info": {"direction": "output"}, "props": {"node.id": 2}},
                   {"id": 4, "type": "PipeWire:Interface:Port", "info": {"direction": "input"}, "props": {"node.id": 1}},
                   {"id": 5, "type": "PipeWire:Interface:Link", "info": {"output-node-id": 2, "input-node-id": 1,
                      "output-port-id": 3, "input-port-id": 4}}]
        scope["require_sink_graph"]({"objects": objects}, sink, synth)
        with self.assertRaisesRegex(RuntimeError, "duplicate"):
            scope["require_sink_graph"]({"objects": objects + [sink]}, sink, synth)
        objects[3]["info"]["direction"] = "output"
        with self.assertRaisesRegex(RuntimeError, "port/direction"):
            scope["require_sink_graph"]({"objects": objects}, sink, synth)
        objects[3]["info"]["direction"] = "input"
        objects[0] = {"id": 1, "type": "PipeWire:Interface:Node", "props": {"object.serial": 99}}
        with self.assertRaisesRegex(RuntimeError, "identity changed"):
            scope["require_sink_graph"]({"objects": objects}, sink, synth)
        # Graph schema policy only, not genuine PipeWire association evidence.

    def test_actual_51_speech_properties_require_original_owner_and_real_module(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helper = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                      and node.name == "speech_selection")
        reader = {"ready": True, "state": "active", "pid": 7274, "start_ticks": 22069,
                  "owner": ":1.724", "uid": 1000, "bus_pid": 7274, "bus_uid": 1000,
                  "version": ["s", "51.2 (rev 41ae4a543)"], "display": ["wayland-0"],
                  "parent_pid": 872, "compositor_pid": 872, "bus_name": "org.gnome.Orca1.Service"}
        calls = []
        properties = {"CurrentServer": 's "Speech Dispatcher"', "CurrentSynthesizer": 's "espeak-ng"'}
        def call(*args, **kwargs):
            calls.append(args)
            return properties[args[-1]]
        scope = {"call": call, "shlex": __import__("shlex"), "orca_observation": lambda: reader,
                 "time": SimpleNamespace(monotonic=lambda: 1)}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(source), "exec"), scope)
        self.assertEqual(scope["speech_selection"](reader)["selection"]["CurrentSynthesizer"], "espeak-ng")
        self.assertTrue(all(args[3] == reader["owner"] for args in calls))
        calls.clear()
        with self.assertRaisesRegex(RuntimeError, "Orca 51"):
            scope["speech_selection"]({**reader, "version": ["s", "50.3"]})
        self.assertEqual(calls, [])
        properties["CurrentSynthesizer"] = 's "dummy"'
        with self.assertRaisesRegex(RuntimeError, "real espeak"):
            scope["speech_selection"](reader)
        properties["CurrentSynthesizer"] = 's "espeak-ng"'
        scope["orca_observation"] = lambda: {**reader, "start_ticks": 22070}
        with self.assertRaisesRegex(RuntimeError, "identity changed"):
            scope["speech_selection"](reader)
        # Property/identity policy only, not actual Orca/SSIP or audio proof.
    def test_setting_mutation_ack_never_observes_vanishing_reader(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helper = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                      and node.name == "mutate_orca_setting")
        calls = []
        value = "false"
        def call(*args, **kwargs):
            calls.append(args)
            if args[:2] == ("gsettings", "get"):
                return value
            return ""
        def departed_reader():
            raise RuntimeError("original reader bus is already gone")
        scope = {"call": call, "orca_observation": departed_reader}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(source), "exec"), scope)
        self.assertEqual(scope["mutate_orca_setting"]("orca-off"),
                         {"requested_enabled": False, "readback_enabled": False})
        self.assertEqual(calls[0][-1], "false")
        value = "true"
        self.assertEqual(scope["mutate_orca_setting"]("orca-on")["readback_enabled"], True)
        self.assertEqual(scope["mutate_orca_setting"]("orca-reset")["requested_enabled"], None)
        value = "false"
        with self.assertRaisesRegex(RuntimeError, "readback disagrees"):
            scope["mutate_orca_setting"]("orca-on")
        value = "malformed"
        with self.assertRaisesRegex(RuntimeError, "readback disagrees"):
            scope["mutate_orca_setting"]("orca-reset")
        # The existing host await remains mandatory; this acknowledgment claims no process departure.

    def test_read_diagnostics_preserve_only_fixed_public_dbus_failure(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        helper = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                      and node.name == "orca_read_error")
        scope = {"subprocess": lane.subprocess}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), str(source), "exec"), scope)
        diagnose = scope["orca_read_error"]
        command = ["runuser", "-u", "tuna-test", "--", "env", "PRIVATE_ENV=do-not-copy",
                   "busctl", "--user", "call", "org.freedesktop.DBus", "/org/freedesktop/DBus",
                   "org.freedesktop.DBus", "GetConnectionUnixProcessID", "s", ":1.527"]
        error = lane.subprocess.CalledProcessError(1, command, stderr="Call failed: owner vanished\n" + "x" * 1024)
        result = diagnose(error)
        self.assertEqual(result["dbus_method"], "GetConnectionUnixProcessID")
        self.assertEqual(result["returncode"], 1)
        self.assertEqual(len(result["stderr"]), 512)
        self.assertNotIn("PRIVATE_ENV", json.dumps(result))
        for unsafe in (["orca", "--testing-token=do-not-copy"],
                       [*command[:-3], "SetLogFileForTesting", "ss", "do-not-copy"]):
            result = diagnose(lane.subprocess.CalledProcessError(1, unsafe, stderr="do-not-copy"))
            self.assertNotIn("stderr", result)
            self.assertNotIn("do-not-copy", json.dumps(result))
        self.assertEqual(diagnose(FileNotFoundError(2, "do-not-copy")),
                         {"exception_type": "FileNotFoundError", "errno": 2})

    def test_guest_transport_keeps_read_failure_and_other_action_output_private(self):
        diagnostic = {"orca_read_error": {"exception_type": "CalledProcessError",
                      "returncode": 1, "dbus_method": "GetVersion", "stderr": "Call failed: owner vanished"}}
        failed = {"exited": True, "exitcode": 1,
                  "out-data": base64.b64encode(json.dumps(diagnostic).encode()).decode(),
                  "err-data": base64.b64encode(b"private arbitrary traceback").decode()}
        actor = lane.guest_agent.GuestAgent.__new__(lane.guest_agent.GuestAgent)
        actor._caller_deadline = None
        for action in ("orca-read", "orca-speech-start"):
            with patch.object(actor, "command", side_effect=[{"pid": 10}, failed]):
                with self.assertRaises(RuntimeError) as caught:
                    actor.run(action)
            message = str(caught.exception)
            self.assertNotIn("private arbitrary traceback", message)
            if action == "orca-read":
                self.assertIn("owner vanished", message)
            else:
                self.assertNotIn("owner vanished", message)
        malformed = ["!", base64.b64encode(b"\xff").decode(),
                     base64.b64encode(b"[").decode(), base64.b64encode(b"[]").decode(),
                     base64.b64encode(b"x" * 4097).decode(), "A" * 5465, None, ["not text"]]
        for output in malformed:
            with patch.object(actor, "command", side_effect=[{"pid": 10}, {**failed, "out-data": output}]):
                with self.assertRaisesRegex(RuntimeError, r"guest lifecycle orca-read failed \(exit=1\)"):
                    actor.run("orca-read")
        # Transport/unit refusal evidence only; actual bus failure comes from CI.

    def test_negative_control_requires_exact_remote_denial_and_distinct_same_uid(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        result = next(node for node in ast.walk(tree) if isinstance(node, ast.Dict)
                      and any(isinstance(key, ast.Constant) and key.value == "denied" for key in node.keys))
        expression = next(value for key, value in zip(result.keys, result.values)
                          if isinstance(key, ast.Constant) and key.value == "denied")
        compiled = compile(ast.Expression(expression), str(source), "eval")
        actor = {"accepted": False, "access_denied": True,
                 "error_name": "org.freedesktop.DBus.Error.AccessDenied",
                 "caller_uid": 1000, "caller_pid": 7200}
        def qualifies(actual):
            return eval(compiled, {"actor": actual, "OWNER": SimpleNamespace(pw_uid=1000),
                                   "before": {"pid": 6874}})
        self.assertTrue(qualifies(actor))
        for invalid in ({**actor, "accepted": True}, {**actor, "access_denied": False},
                        {**actor, "error_name": "org.freedesktop.DBus.Error.NoReply"},
                        {**actor, "error_name": None}, {**actor, "caller_uid": 0},
                        {**actor, "caller_pid": 6874}):
            self.assertFalse(qualifies(invalid))
        # Parsing/refusal policy only. The VM still has to obtain the error from
        # the actual compositor, and preserve its genuine reader's authority.

    def test_native_grabs_wait_for_same_actual_reader_and_retain_samples(self):
        reader = {"pid": 6914, "start_ticks": 21798, "owner": ":1.685",
                  "uid": 1000, "bus_pid": 6914, "bus_uid": 1000,
                  "version": ["s", "50.3"], "display": ["wayland-0"],
                  "parent_pid": 840, "compositor_pid": 840,
                  "bus_name": "org.gnome.Orca.Service", "ready": True, "state": "active",
                  "keyboard": {"owner": ":1.685", "reader_pid": 6914, "watch": True,
                               "modifier_count": 0, "keystroke_count": 0}}
        pending = {**reader, "keyboard": dict(reader["keyboard"])}
        ready = {**reader, "keyboard": {**reader["keyboard"], "modifier_count": 2,
                                       "keystroke_count": 464}}
        observations = [reader]
        with patch.object(lane.time, "monotonic", return_value=0), patch.object(lane.time, "sleep"):
            samples = iter([pending, ready])
            self.assertIs(lane.await_orca_keyboard(reader, lambda: next(samples), observations), ready)
        self.assertEqual(observations, [reader, pending, ready])
        with patch.object(lane.time, "monotonic", return_value=0):
            with self.assertRaisesRegex(RuntimeError, "before deadline"):
                lane.await_orca_keyboard(reader, lambda: self.fail("expired wait read"), [], timeout=0)
        for replacement in ({**ready, "pid": 6915}, {**ready, "start_ticks": 21799},
                            {**ready, "owner": ":1.686"},
                            {**ready, "keyboard": {**ready["keyboard"], "owner": ":1.686"}},
                            {**ready, "keyboard": {**ready["keyboard"], "owner": None}}):
            observations = [reader]
            with patch.object(lane.time, "monotonic", return_value=0), patch.object(lane.time, "sleep"):
                with self.assertRaisesRegex(RuntimeError, "changed before"):
                    lane.await_orca_keyboard(reader, lambda: replacement, observations)
            self.assertEqual(observations, [reader, replacement])
        # Pure wait policy only: the CI VM must still supply real PID/UID/bus
        # credentials and genuine Orca WatchKeyboard/SetKeyGrabs observations.

    def test_negative_control_consumes_actual_inventory_identity_contract(self):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        producer = next(node for node in tree.body
                        if isinstance(node, ast.FunctionDef) and node.name == "inventory")
        record = next(node for node in ast.walk(producer) if isinstance(node, ast.Dict)
                      and any(isinstance(key, ast.Constant) and key.value == "start_ticks"
                              for key in node.keys))
        stat = ["0"] * 20
        stat[19] = "18000"
        actual = eval(compile(ast.Expression(record), str(source), "eval"), {
            "path": SimpleNamespace(name="874"), "uid": 1000,
            "executable": "tuna-compositor", "stat": stat})
        consumer = next(node for node in tree.body
                        if isinstance(node, ast.FunctionDef) and node.name == "owned_compositor")
        scope = {"OWNER": SimpleNamespace(pw_uid=1000)}
        exec(compile(ast.Module(body=[consumer], type_ignores=[]), str(source), "exec"), scope)
        select = scope["owned_compositor"]
        self.assertIs(select([actual, {**actual, "executable": "tuna-shell-gtk"}]), actual)
        for invalid in ([], [{**actual, "uid": 1001}], [actual, {**actual, "pid": 875}]):
            with self.assertRaises(RuntimeError):
                select(invalid)
        # This verifies producer/consumer shape and refusal policy. Only the
        # genuine VM can qualify actual bus credentials and reader exclusion.





class BootApi(unittest.TestCase):
    def test_already_woken_held_key_prompt_does_not_submit_empty_password(self):
        tree = ast.parse((Path(__file__).resolve().parents[1] / "tuna-vm-lane").read_text())
        helper = next(node for node in ast.walk(tree)
                      if isinstance(node, ast.FunctionDef) and node.name == "pam_unlock")
        events = []
        qmp = SimpleNamespace(keys=lambda *keys: events.append(keys),
                              type_text=lambda text: events.append("fixture typed"))
        scope = {"qmp": qmp, "time": SimpleNamespace(sleep=lambda delay: None),
                 "await_state": lambda predicate, timeout: predicate({"state": {"locked": False}})}
        exec(compile(ast.Module(body=[helper], type_ignores=[]), "<actual-pam-helper>", "exec"), scope)
        scope["pam_unlock"](wake=False)
        self.assertEqual(events, [("ctrl", "a"), "fixture typed", ("ret",)])
        events.clear()
        scope["pam_unlock"]()
        self.assertEqual(events, [("ret",), ("ctrl", "a"), "fixture typed", ("ret",)])
        # Actual prompt/PAM transitions still require the genuine hardware VM.


    def test_qmp_command_accepts_protocol_name_argument(self):
        qmp = lane.baseline.Qmp.__new__(lane.baseline.Qmp)
        qmp.file = io.StringIO()
        qmp._read = lambda: {"return": {}}
        with tempfile.TemporaryDirectory() as out:
            lane.Recorder(qmp, out)
            qmp.cmd("trace-event-set-state", name="virtio_gpu_cmd_set_scanout", enable=True)
        wire = json.loads(qmp.file.getvalue())
        self.assertEqual(wire, {"execute": "trace-event-set-state", "arguments": {
            "name": "virtio_gpu_cmd_set_scanout", "enable": True}})

    def test_qmp_raises_connect_error_when_qemu_never_creates_its_socket(self):
        # Run 44851956404: QEMU aborted before -qmp existed and the old loop
        # fell through to a read on an unconnected socket (Errno 22 EINVAL).
        with tempfile.TemporaryDirectory() as scratch, \
                patch.object(lane.baseline.time, "sleep") as sleep:
            with self.assertRaises(FileNotFoundError):
                lane.baseline.Qmp(os.path.join(scratch, "qmp.sock"))
        self.assertEqual(sleep.call_count, 99)

    def test_existing_four_value_performance_call_keeps_original_devices(self):
        with patch.object(lane.os.path, "exists", return_value=True), patch.object(lane.os, "access", return_value=True), patch.object(lane.subprocess, "Popen") as spawn:
            process, qmp, serial, kvm = lane.boot("disk.raw", "/out", "/scratch", 30)
            self.assertIs(process, spawn.return_value)
            self.assertEqual((qmp, serial, kvm), ("/scratch/qmp.sock", "/out/serial.log", True))
            command = spawn.call_args.args[0]
            self.assertIn("-enable-kvm", command)
            shared = lane.baseline.gpu_devices()
            offset = command.index(shared[1]) - 1
            self.assertEqual(command[offset:offset + len(shared)], shared)
            self.assertNotIn("virtio-serial-pci", command)
            self.assertFalse(any("guest_agent" in value for value in command))

    def test_explicit_guest_agent_adds_transport_and_returns_socket(self):
        with patch.object(lane.os.path, "exists", return_value=True), patch.object(lane.os, "access", return_value=True), patch.object(lane.subprocess, "Popen") as spawn:
            process, qmp, serial, kvm, agent = lane.boot("disk.raw", "/out", "/scratch", 30, guest_agent=True)
            self.assertIs(process, spawn.return_value)
            self.assertEqual(agent, "/scratch/qga.sock")
            command = spawn.call_args.args[0]
            self.assertIn("virtio-serial-pci", command)
            self.assertIn("virtserialport,chardev=tuna-qga,name=org.qemu.guest_agent.0", command)
            self.assertFalse(any("tuna-perf" in value for value in command))

    def test_observer_records_get_their_own_virtio_port_not_the_serial_console(self):
        # Run 40931135786: records forwarded to the 8250 console stalled frames.
        with patch.object(lane.os.path, "exists", return_value=True), patch.object(lane.os, "access", return_value=True), patch.object(lane.subprocess, "Popen") as spawn:
            lane.boot("disk.raw", "/out", "/scratch", 30, guest_agent=True, observer_records="/out/observer-records.log")
            command = spawn.call_args.args[0]
            self.assertEqual(command.count("virtio-serial-pci"), 1)
            self.assertIn("file,path=/out/observer-records.log,id=tuna-perf", command)
            self.assertIn("virtserialport,chardev=tuna-perf,name=org.tuna.perf.0", command)
            self.assertEqual(command[command.index("-serial") + 1], "file:/out/serial.log")
            with self.assertRaises(ValueError):
                lane.boot("disk.raw", "/out", "/scratch", 30, observer_records="/out/observer-records.log")

    def test_explicit_sync_boot_keeps_std_vga_for_display_and_virgl_for_render(self):
        env = {"LIBGL_ALWAYS_SOFTWARE": "1", "GALLIUM_DRIVER": "llvmpipe"}
        with patch.object(lane.os.path, "exists", return_value=True), patch.object(lane.os, "access", return_value=True), patch.object(lane.subprocess, "Popen") as spawn, patch.dict(lane.os.environ, env, clear=False):
            lane.boot("disk.raw", "/out", "/scratch", 30, profile="explicit-sync")
            command = spawn.call_args.args[0]
            self.assertEqual(command[command.index("-display") + 1], "egl-headless")
            self.assertNotIn("-vga", command)
            self.assertIn("pcie-root-port,id=tuna-gpu-port,chassis=1,slot=1", command)
            self.assertIn(f"virtio-gpu-gl-pci,bus=tuna-gpu-port,xres={lane.WIDTH},yres={lane.HEIGHT}", command)
            self.assertFalse(any("virtio-vga" in value for value in command))

    def test_explicit_sync_devices_match_the_receipt_launcher(self):
        import sys
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        try:
            import explicit_sync_vm
        finally:
            sys.path.remove(os.path.dirname(os.path.abspath(__file__)))
        self.assertEqual(explicit_sync_vm.gpu_devices(lane.WIDTH, lane.HEIGHT),
                         lane.native_gpu_devices("explicit-sync"))

    def test_explicit_sync_boot_refuses_without_software_gl_launcher(self):
        with patch.object(lane.os.path, "exists", return_value=True), patch.object(lane.os, "access", return_value=True), patch.object(lane.subprocess, "Popen"), patch.dict(lane.os.environ, {}, clear=True):
            with self.assertRaises(RuntimeError):
                lane.boot("disk.raw", "/out", "/scratch", 30, profile="explicit-sync")

    def test_explicit_sync_boot_refuses_without_host_render_node(self):
        env = {"LIBGL_ALWAYS_SOFTWARE": "1", "GALLIUM_DRIVER": "llvmpipe"}
        with patch.object(lane.os.path, "exists", return_value=True), patch.object(lane.os, "access", return_value=False), patch.object(lane.subprocess, "Popen"), patch.dict(lane.os.environ, env, clear=False):
            with self.assertRaises(RuntimeError):
                lane.boot("disk.raw", "/out", "/scratch", 30, profile="explicit-sync")


class NativeMouseSelection(unittest.TestCase):
    def mouse(self, name="QEMU Virtio Mouse", absolute=False, current=False, index=8):
        return {"name":name,"absolute":absolute,"current":current,"index":index}
    def test_native_device_is_opt_in_and_preserves_performance_default(self):
        with patch.object(lane.os.path,"exists",return_value=True), patch.object(lane.os,"access",return_value=True), patch.object(lane.subprocess,"Popen") as spawn:
            lane.boot("disk.raw","/out","/scratch",30,guest_agent=True)
            self.assertNotIn("virtio-mouse-pci,id=tuna-relative-mouse",spawn.call_args.args[0])
            lane.boot("disk.raw","/out","/scratch",30,guest_agent=True,native_relative_mouse=True)
            self.assertIn("virtio-mouse-pci,id=tuna-relative-mouse",spawn.call_args.args[0])
    def test_actual_selected_name_index_and_mode_are_observed(self):
        class Qmp:
            def __init__(self):self.calls=[]
            def cmd(qmp,command,**arguments):
                qmp.calls.append((command,arguments))
                if command=='human-monitor-command':return ''
                return [self.mouse(current=len(qmp.calls)>1)]
        qmp=Qmp();proof=lane.select_corner_mouse(qmp,True)
        self.assertEqual(qmp.calls,[('query-mice',{}),('human-monitor-command',{'command-line':'mouse_set 8'}),('query-mice',{})])
        self.assertTrue(proof['after'][0]['current'])
        self.assertFalse(proof['requested_absolute'])
    def test_wrong_name_duplicate_mode_or_index_cannot_be_selected(self):
        bad=[[self.mouse(name='QEMU PS/2 Mouse')],[self.mouse(),self.mouse(index=9)],
             [self.mouse(absolute=True)],[self.mouse(index=True)],[self.mouse(index=-1)]]
        for inventory in bad:
            with self.subTest(inventory=inventory):
                qmp=SimpleNamespace(cmd=lambda *args,**kwargs:inventory)
                with self.assertRaises(RuntimeError):lane.select_corner_mouse(qmp,True)
    def test_failed_or_wrong_current_handler_cannot_prove_selection(self):
        for result in ([self.mouse(current=False)],[self.mouse(name='vmmouse',absolute=True,current=True)],
                       [self.mouse(current=True,index=9)]):
            replies=iter([[self.mouse()],'',result])
            with self.subTest(result=result),self.assertRaises(RuntimeError):
                lane.select_corner_mouse(SimpleNamespace(cmd=lambda *args,**kwargs:next(replies)),True)
    def test_original_handler_must_exist_and_restore_its_exact_identity(self):
        original=self.mouse(name='vmmouse',absolute=True,current=True,index=7)
        replies=iter([[original,self.mouse()],'',[original,self.mouse()]])
        proof=lane.restore_corner_mouse(SimpleNamespace(cmd=lambda *args,**kwargs:next(replies)),original)
        self.assertEqual(proof['after'][0],original)
        with self.assertRaisesRegex(RuntimeError,'disappeared'):
            lane.restore_corner_mouse(SimpleNamespace(cmd=lambda *args,**kwargs:[self.mouse()]),original)


class InputProbePlacement(unittest.TestCase):
    def test_click_uses_placement_after_first_buffer(self):
        class FrameReached(Exception):
            pass

        clicks = []
        inventory_calls = []
        provisional = {"state": {"windows": [
            {"app_id": "org.tuna.VmInput", "rect": [0, 0, 800, 600]}]}}
        placed = {"state": {"windows": [
            {"app_id": "org.tuna.VmInput", "rect": [500, 250, 400, 240]}]}}

        def run(action):
            if action == "inventory":
                inventory_calls.append(action)
                return provisional if len(inventory_calls) == 1 else placed
            if action == "input-ready":
                return {"pid": 42, "count": 0, "mapped": True,
                        "active": bool(clicks), "width": 400, "height": 240}
            self.assertEqual(action, "start-input-probe")
            return {"started": True}

        def frame(_path):
            raise FrameReached()

        qmp = SimpleNamespace(click=lambda x, y: clicks.append((x, y)), frame=frame)
        with tempfile.TemporaryDirectory() as out:
            with self.assertRaises(FrameReached):
                lane.run_lifecycle(qmp, SimpleNamespace(run=run), out, "/unused", lambda *_: None)
            self.assertEqual(clicks, [(600, 350)])
            mapped = json.loads((Path(out) / "lifecycle/input-mapped.json").read_text())
            self.assertEqual(mapped, placed)
            ready = json.loads((Path(out) / "lifecycle/input-ready.json").read_text())
            self.assertTrue(ready["active"])


class RepeatedCoverage(unittest.TestCase):
    def run_boots(self, root, manifests, returncodes=None):
        next_boot = iter(zip(manifests, returncodes or [0] * len(manifests)))

        def boot(command, check):
            self.assertFalse(check)
            manifest, code = next(next_boot)
            destination = Path(command[command.index("--out") + 1])
            destination.mkdir(parents=True, exist_ok=True)
            (destination / "manifest.json").write_text(json.dumps({"assertions": manifest}))
            return SimpleNamespace(returncode=code)

        args = SimpleNamespace(out=str(root), boots=5, disk="disk.raw", timeout=30,
                               tour=True, published=False, require_kvm=False,
                               meta=[])
        with patch.object(lane.subprocess, "run", side_effect=boot):
            lane.repeat_boots(args)

    def test_final_lifecycle_check_does_not_claim_five_observations(self):
        startup = {"V-DRM": {"pass": True}}
        full = {**startup, "V-SUSPEND": {"pass": True}}
        with tempfile.TemporaryDirectory() as root:
            self.run_boots(root, [startup] * 4 + [full])
            proof = json.loads((Path(root) / "repeat-manifest.json").read_text())
            self.assertEqual(proof["assertion_coverage"]["V-DRM"]["passed_boots"], [1, 2, 3, 4, 5])
            self.assertEqual(proof["assertion_coverage"]["V-SUSPEND"]["observed_boots"], [5])
            lines = (Path(root) / "assertions.txt").read_text().splitlines()
            self.assertTrue(any(line.startswith("V-SUSPEND pass observed on 1/5") for line in lines))

    def test_missing_baseline_check_is_fatal_and_retained(self):
        startup = {"V-DRM": {"pass": True}}
        with tempfile.TemporaryDirectory() as root:
            with self.assertRaisesRegex(SystemExit, "repeated boot gate failed"):
                self.run_boots(root, [startup, {}, startup, startup, startup])
            proof = json.loads((Path(root) / "repeat-manifest.json").read_text())
            self.assertEqual(proof["assertion_coverage"]["V-DRM"]["missing_boots"], [2])
            self.assertIn("V-DRM fail observed on 4/5", (Path(root) / "assertions.txt").read_text())

    def test_observed_failure_and_failed_process_each_remain_fatal(self):
        startup = {"V-DRM": {"pass": True}}
        for last, codes in [({"V-DRM": {"pass": False}}, [0] * 5),
                            (startup, [0, 0, 0, 0, 1])]:
            with self.subTest(last=last, codes=codes), tempfile.TemporaryDirectory() as root:
                with self.assertRaisesRegex(SystemExit, "repeated boot gate failed"):
                    self.run_boots(root, [startup] * 4 + [last], codes)
                proof = json.loads((Path(root) / "repeat-manifest.json").read_text())
                self.assertEqual(proof["boot_results"][-1]["returncode"], codes[-1])
                self.assertIn("V-REPEAT fail", (Path(root) / "assertions.txt").read_text())


class PciCapabilities(unittest.TestCase):
    def probe(self, pm_control, pcie=True, cycle=False):
        helper = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(helper.read_text())
        function = next(node for node in tree.body if isinstance(node, ast.FunctionDef)
                        and node.name == "gpu_pci_caps")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            drm = root / "drm"
            pci = root / "0000:01:00.0"
            (drm / "card1").mkdir(parents=True)
            pci.mkdir()
            (drm / "card1/device").symlink_to(pci, target_is_directory=True)
            data = bytearray(256)
            data[0x34] = 0x40
            data[0x40] = 1
            data[0x41] = 0x50 if pcie else (0x40 if cycle else 0)
            data[0x44:0x46] = pm_control.to_bytes(2, "little")
            if pcie:
                data[0x50] = 0x10
                data[0x51] = 0x40 if cycle else 0
            (pci / "config").write_bytes(data)
            namespace = {"pathlib": SimpleNamespace(Path=lambda path: drm)}
            exec(compile(ast.Module(body=[function], type_ignores=[]), str(helper), "exec"), namespace)
            return namespace["gpu_pci_caps"]()["card1"]

    def test_actual_no_soft_reset_and_pcie_are_reported(self):
        caps = self.probe(8)
        self.assertTrue(caps["no_soft_reset"])
        self.assertEqual(caps["power_state"], 0)
        self.assertEqual((caps["pm_capability"], caps["pcie_capability"]), (0x40, 0x50))
        self.assertEqual(caps["slot"], "0000:01:00.0")

    def test_d3hot_is_distinct_from_no_soft_reset(self):
        caps = self.probe(3)
        self.assertFalse(caps["no_soft_reset"])
        self.assertEqual(caps["power_state"], 3)

    def test_pm_without_pcie_cannot_masquerade_as_supported_topology(self):
        self.assertEqual(self.probe(8, pcie=False)["pcie_capability"], 0)

    def test_capability_cycle_is_bounded(self):
        self.assertTrue(self.probe(8, cycle=True)["no_soft_reset"])


class UsbBusDiscovery(unittest.TestCase):
    QTREE = """bus: main-system-bus
  type System
  dev: qemu-xhci, id ""
    bus: usb-bus.0
      type USB
      dev: usb-tablet, id ""
        port = "1"
      dev: usb-kbd, id ""
        port = "2"
"""

    def test_typed_usb_bus_wins(self):
        self.assertEqual(lane.usb_bus_from_qtree(self.QTREE), "usb-bus.0")

    def test_endpoint_devices_name_the_bus_without_a_type_line(self):
        qtree = self.QTREE.replace("      type USB\n", "")
        self.assertEqual(lane.usb_bus_from_qtree(qtree), "usb-bus.0")

    def test_controllers_never_pose_as_endpoints(self):
        qtree = ("bus: main-system-bus\n  type System\n"
                 "  dev: usb-ehci, id \"\"\n    bus: usb-bus.0\n")
        with self.assertRaises(RuntimeError):
            lane.usb_bus_from_qtree(qtree)

    def test_missing_usb_bus_raises(self):
        with self.assertRaises(RuntimeError):
            lane.usb_bus_from_qtree("bus: main-system-bus\n  type System\n")


class InterleavedShellStartup(unittest.TestCase):
    # Run 38102898073 repeat-04: serial/journal interleaving sheared the
    # shell's keybindings payload onto later records, leaving a bare
    # `tuna-shell-gtk: keybindings:` line that the old trailing-space
    # SHELL_RE missed (900 s harness hang; artifact 11689550567).
    FIXTURE = Path(__file__).resolve().parent / "fixtures" / "vm-lane-interleaved-shell-startup.log"

    def test_split_startup_prefix_is_recognized(self):
        text = self.FIXTURE.read_text()
        self.assertIsNotNone(lane.SHELL_RE.search(text))

    def test_unsplit_startup_line_still_matches(self):
        text = "tuna-shell-gtk: keybindings: 82 grabs, maximize on [\"<Super>Up\"]\n"
        self.assertIsNotNone(lane.SHELL_RE.search(text))

    def test_supervision_exhausted_still_rejects(self):
        text = self.FIXTURE.read_text() + lane.EXHAUSTED + "\n"
        shell = lane.SHELL_RE.search(text)
        self.assertTrue(shell)
        self.assertFalse(bool(shell) and lane.EXHAUSTED not in text)


class CustomAccelerationCohort(unittest.TestCase):
    def policy(self, baseline):
        source = Path(lane.__file__)
        tree = ast.parse(source.read_text())
        helpers = [next(node for node in ast.walk(tree)
                        if isinstance(node, ast.FunctionDef) and node.name == name)
                   for name in ("custom_mice", "custom_profile")]
        scope = {}
        exec(compile(ast.Module(body=helpers, type_ignores=[]), str(source), "exec"), scope)
        scope["custom_names"] = sorted(d["name"] for d in scope["custom_mice"](baseline))
        return scope["custom_profile"]

    def devices(self, profile):
        # Both failed run 41147696888 jobs expose these same-name devices.
        return [
            {"name": "QEMU Virtio Mouse", "kind": "pointer",
             "accel_custom_available": True, "accel_profile": profile},
            {"name": "VirtualPS/2 VMware VMMouse", "kind": "pointer",
             "accel_custom_available": True, "accel_profile": profile},
            {"name": "VirtualPS/2 VMware VMMouse", "kind": "pointer",
             "accel_custom_available": False, "accel_profile": None},
        ]

    def test_shared_name_does_not_include_absolute_device(self):
        policy = self.policy(self.devices("adaptive"))
        for profile, expect_custom in (("custom", True), ("adaptive", False)):
            with self.subTest(profile=profile):
                self.assertTrue(policy(expect_custom)(
                    {"state": {"input_devices": self.devices(profile)}}))

    def test_every_capable_mouse_must_reach_expected_profile(self):
        devices = self.devices("custom")
        policy = self.policy(devices)
        devices[1]["accel_profile"] = "adaptive"
        self.assertFalse(policy(True)({"state": {"input_devices": devices}}))
        self.assertFalse(policy(False)({"state": {"input_devices": devices}}))

    def test_disappearing_or_unavailable_mouse_cannot_pass(self):
        baseline = self.devices("custom")
        policy = self.policy(baseline)
        for devices in ([], baseline[:1], self.devices("custom")):
            if len(devices) == 3:
                devices[1]["accel_custom_available"] = False
            with self.subTest(devices=devices):
                self.assertFalse(policy(True)({"state": {"input_devices": devices}}))

    def test_replacement_mouse_does_not_stand_in_for_baseline_cohort(self):
        devices = self.devices("custom")
        policy = self.policy(devices)
        devices[1]["name"] = "another custom-capable mouse"
        self.assertFalse(policy(True)({"state": {"input_devices": devices}}))


class TourRecorderTests(unittest.TestCase):
    # Success paths test ordering and frame ownership, not host scheduling speed.
    # Only explicit expiry tests below use shorter, controlled deadlines.
    SCHEDULING_TIMEOUT = 10

    def controlled_timer(self, timers, deadline_reached=None):
        """Keep real watchdog threads, but let the fixture advance their clock."""
        import threading
        class ControlledTimer(threading.Timer):
            def __init__(self, *args, **kwargs):
                super().__init__(*args, **kwargs)
                self.deadline_reached = (
                    deadline_reached if deadline_reached is not None else threading.Event())
                self.fired = threading.Event()
                timers.append(self)

            def run(self):
                self.deadline_reached.wait(self.interval)
                if not self.finished.is_set():
                    self.fired.set()
                    self.function(*self.args, **self.kwargs)
                self.finished.set()

            def cancel(self):
                super().cancel()
                self.deadline_reached.set()

        return ControlledTimer

    def recorder(self, directory, command, timeout=SCHEDULING_TIMEOUT):
        return lane.Recorder(SimpleNamespace(cmd=command), directory, timeout=timeout)

    def test_still_finishes_before_next_key_and_records_exact_frame(self):
        events = []
        def command(name, **args):
            events.append(name)
            if name == "screendump":
                Path(args["filename"]).write_bytes(b"completed pixels")
        with tempfile.TemporaryDirectory() as directory:
            recorder = self.recorder(directory, command)
            recorder.still("overview")
            recorder.qmp.cmd("send-key")
            self.assertEqual(events, ["screendump", "send-key"])
            self.assertEqual(recorder.stills, {"overview": 0})
            self.assertEqual(recorder.n, 1)
            self.assertEqual((Path(recorder.dir) / "f000000.png").read_bytes(), b"completed pixels")
            recorder.close()

    def test_periodic_and_still_frames_share_collision_free_indices(self):
        import threading
        entered, release = threading.Event(), threading.Event()
        calls = []
        def command(name, **args):
            calls.append(args["filename"])
            if len(calls) == 1:
                entered.set()
                self.assertTrue(release.wait(self.SCHEDULING_TIMEOUT))
            Path(args["filename"]).write_bytes(str(len(calls)).encode())
        with tempfile.TemporaryDirectory() as directory:
            recorder = self.recorder(directory, command)
            errors = []
            def capture():
                try:
                    recorder._capture()
                except BaseException as error:
                    errors.append(error)
            worker = threading.Thread(target=capture)
            worker.start()
            self.assertTrue(entered.wait(self.SCHEDULING_TIMEOUT))
            release.set()
            recorder.still("calendar")
            worker.join(self.SCHEDULING_TIMEOUT)
            self.assertFalse(worker.is_alive())
            self.assertEqual(errors, [])
            self.assertEqual(recorder.stills["calendar"], 1)
            self.assertEqual(recorder.n, 2)
            self.assertEqual(sorted(p.name for p in Path(recorder.dir).iterdir()),
                             ["f000000.png", "f000001.png"])
            recorder.close()

    def test_failed_capture_has_no_still_or_reused_frame(self):
        def command(name, **args):
            Path(args["filename"]).write_bytes(b"partial")
            raise RuntimeError("QMP refused")
        with tempfile.TemporaryDirectory() as directory:
            recorder = self.recorder(directory, command)
            with self.assertRaisesRegex(RuntimeError, "QMP refused"):
                recorder.still("lock")
            self.assertEqual(recorder.stills, {})
            self.assertEqual(recorder.n, 0)
            self.assertEqual(list(Path(recorder.dir).iterdir()), [])
            with self.assertRaisesRegex(RuntimeError, "capture failed"):
                recorder.close()

    def test_missing_frame_times_out_without_accepting_future_input(self):
        import time
        with tempfile.TemporaryDirectory() as directory:
            recorder = self.recorder(directory, lambda *args, **kwargs: None, timeout=0.03)
            now = [0.0]
            def advance(seconds):
                now[0] += seconds
            start = time.monotonic()
            with patch.object(lane.time, "monotonic", lambda: now[0]), \
                    patch.object(recorder.stop, "wait", advance):
                with self.assertRaisesRegex(TimeoutError, "screendump did not produce a frame"):
                    recorder.still("app-grid")
            self.assertGreaterEqual(now[0], recorder.timeout)
            self.assertLess(time.monotonic() - start, self.SCHEDULING_TIMEOUT)
            with self.assertRaisesRegex(RuntimeError, "previously failed"):
                recorder.qmp.cmd("send-key")
            self.assertEqual(recorder.stills, {})
            with self.assertRaises(RuntimeError):
                recorder.close()

    def test_stalled_real_socket_times_out_and_recorder_thread_stops(self):
        import socket
        import threading
        left, right = socket.socketpair()
        entered = threading.Event()
        timers = []
        def command(*args, **kwargs):
            entered.set()
            return left.recv(1)
        try:
            qmp = SimpleNamespace(sock=left, cmd=command)
            timer = self.controlled_timer(timers, entered)
            with tempfile.TemporaryDirectory() as directory, patch.object(lane.threading, "Timer", timer):
                recorder = lane.Recorder(qmp, directory, timeout=self.SCHEDULING_TIMEOUT)
                recorder.thread.start()
                self.assertTrue(entered.wait(self.SCHEDULING_TIMEOUT))
                with self.assertRaisesRegex(RuntimeError, "capture failed"):
                    recorder.close()
                self.assertFalse(recorder.thread.is_alive())
                self.assertEqual(recorder.n, 0)
                self.assertEqual(list(Path(recorder.dir).iterdir()), [])
                self.assertIs(qmp.cmd, recorder.original_cmd)
                self.assertIsInstance(recorder.error, TimeoutError)
                self.assertEqual(len(timers), 1)
                self.assertTrue(timers[0].fired.is_set())
                self.assertFalse(timers[0].is_alive())
        finally:
            left.close()
            right.close()

    def test_frame_identity_collision_fails_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            recorder = self.recorder(directory, lambda *args, **kwargs: self.fail("must not overwrite"))
            target = Path(recorder.dir) / "f000000.png"
            target.write_bytes(b"existing")
            with self.assertRaisesRegex(RuntimeError, "identity already exists"):
                recorder.still("intro")
            self.assertEqual(target.read_bytes(), b"existing")
            self.assertEqual(recorder.stills, {})
            with self.assertRaises(RuntimeError):
                recorder.close()

    def assert_continuous_transport_is_bounded(self, partial, background=False):
        import socket
        import threading
        import time
        left, right = socket.socketpair()
        stop, entered = threading.Event(), threading.Event()
        timers = []
        timer = self.controlled_timer(timers, entered)
        def server():
            right.settimeout(self.SCHEDULING_TIMEOUT)
            try:
                right.recv(4096)  # Genuine baseline.Qmp command was sent.
                payload = b' ' if partial else b'{"event":"TEST"}\n'
                if partial:
                    right.sendall(b'{')
                chunks = 0
                while not stop.wait(0.002):
                    right.sendall(payload)
                    chunks += 1
                    if chunks == 3:
                        # Expire only after the peer has begun the event flood
                        # or partial-line dribble, never before its first read.
                        entered.set()
            except OSError:
                pass
        worker = threading.Thread(target=server)
        worker.start()
        qmp = lane.baseline.Qmp.__new__(lane.baseline.Qmp)
        qmp.sock = left
        qmp.file = left.makefile("rw")
        try:
            with tempfile.TemporaryDirectory() as directory, patch.object(lane.threading, "Timer", timer):
                recorder = lane.Recorder(qmp, directory, timeout=self.SCHEDULING_TIMEOUT)
                started = time.monotonic()
                if background:
                    recorder.thread.start()
                    self.assertTrue(entered.wait(self.SCHEDULING_TIMEOUT))
                    with self.assertRaisesRegex(RuntimeError, "capture failed"):
                        recorder.close()
                    self.assertFalse(recorder.thread.is_alive())
                else:
                    with self.assertRaises(TimeoutError):
                        recorder.still("overview")
                    with self.assertRaisesRegex(RuntimeError, "previously failed"):
                        recorder.qmp.cmd("send-key")
                    with self.assertRaisesRegex(RuntimeError, "capture failed"):
                        recorder.close()
                self.assertLess(time.monotonic() - started, self.SCHEDULING_TIMEOUT)
                self.assertTrue(entered.is_set())
                self.assertEqual(recorder.n, 0)
                self.assertEqual(recorder.stills, {})
                self.assertEqual(list(Path(recorder.dir).iterdir()), [])
                self.assertTrue(timers)
                self.assertTrue(all(t.fired.is_set() for t in timers))
                self.assertTrue(all(not t.is_alive() for t in timers))
                self.assertEqual(left.recv(1), b'')  # Timeout permanently retires this transport.
        finally:
            stop.set()
            right.close()
            worker.join(self.SCHEDULING_TIMEOUT)
            qmp.file.close()
            left.close()
        self.assertFalse(worker.is_alive())

    def test_continuous_qmp_events_have_absolute_deadline(self):
        self.assert_continuous_transport_is_bounded(partial=False)

    def test_partial_qmp_line_dribble_has_absolute_deadline(self):
        self.assert_continuous_transport_is_bounded(partial=True)

    def test_background_event_flood_recorder_stops_without_timer_leak(self):
        self.assert_continuous_transport_is_bounded(partial=False, background=True)

    def test_success_cancels_watchdog_before_next_command(self):
        import socket
        import threading

        left, right = socket.socketpair()
        right.settimeout(self.SCHEDULING_TIMEOUT)
        timers, errors = [], []
        timer = self.controlled_timer(timers)
        def server():
            try:
                with right.makefile("rw") as stream:
                    for _ in range(2):
                        request = json.loads(stream.readline())
                        if request["execute"] == "screendump":
                            Path(request["arguments"]["filename"]).write_bytes(b"complete")
                        stream.write('{"return":{}}\n')
                        stream.flush()
            except BaseException as error:
                errors.append(error)
        worker = threading.Thread(target=server)
        worker.start()
        qmp = lane.baseline.Qmp.__new__(lane.baseline.Qmp)
        qmp.sock, qmp.file = left, left.makefile("rw")
        try:
            with tempfile.TemporaryDirectory() as directory, patch.object(lane.threading, "Timer", timer):
                recorder = lane.Recorder(qmp, directory, timeout=self.SCHEDULING_TIMEOUT)
                recorder.still("intro")
                self.assertEqual(len(timers), 1)
                self.assertGreater(timers[0].interval, 0)
                self.assertLessEqual(timers[0].interval, recorder.timeout)
                self.assertTrue(timers[0].finished.is_set())
                self.assertFalse(timers[0].is_alive())
                self.assertFalse(timers[0].fired.is_set())
                # The first deadline has elapsed before input resumes. A
                # canceled, joined callback cannot retire the shared socket.
                timers[0].deadline_reached.set()
                self.assertEqual(qmp.cmd("send-key"), {})
                recorder.close()
                self.assertEqual(len(timers), 2)
                self.assertTrue(all(not t.is_alive() for t in timers))
                self.assertTrue(all(not t.fired.is_set() for t in timers))
        finally:
            right.close()
            worker.join(self.SCHEDULING_TIMEOUT)
            qmp.file.close()
            left.close()
        self.assertFalse(worker.is_alive())
        self.assertEqual(errors, [])

    def test_mark_lock_wait_is_bounded(self):
        import threading
        held, release = threading.Event(), threading.Event()
        with tempfile.TemporaryDirectory() as directory:
            recorder = self.recorder(directory, lambda *args, **kwargs: None, timeout=0.02)
            def hold():
                with recorder.lock:
                    held.set()
                    release.wait(self.SCHEDULING_TIMEOUT)
            worker = threading.Thread(target=hold)
            worker.start()
            try:
                self.assertTrue(held.wait(self.SCHEDULING_TIMEOUT))
                with self.assertRaises(TimeoutError):
                    recorder.mark("overview")
                self.assertEqual(recorder.marks, [])
            finally:
                release.set()
                worker.join(self.SCHEDULING_TIMEOUT)
            self.assertFalse(worker.is_alive())
            with self.assertRaisesRegex(RuntimeError, "capture failed"):
                recorder.close()

    def test_existing_pending_capture_is_never_removed(self):
        with tempfile.TemporaryDirectory() as directory:
            recorder = self.recorder(directory, lambda *args, **kwargs: self.fail("must not overwrite"))
            target = Path(recorder.dir) / "f000000.png.pending"
            target.write_bytes(b"existing pending")
            with self.assertRaisesRegex(RuntimeError, "identity already exists"):
                recorder.still("intro")
            self.assertEqual(target.read_bytes(), b"existing pending")
            with self.assertRaises(RuntimeError):
                recorder.close()

    def test_periodic_indexing_and_marks_have_no_future_frame_offset(self):
        def command(name, **args):
            Path(args["filename"]).write_bytes(b"frame")
        with tempfile.TemporaryDirectory() as directory:
            recorder = self.recorder(directory, command)
            recorder._capture()
            recorder.mark("overview")
            recorder.still("overview")
            self.assertEqual(recorder.marks, [(1, "overview")])
            self.assertEqual(recorder.stills, {"overview": 1})
            self.assertEqual(recorder.n, 2)
            self.assertEqual([frame["index"] for frame in recorder.frames], [0, 1])
            self.assertEqual([frame["mode"] for frame in recorder.frames], ["periodic", "still"])
            for frame in recorder.frames:
                self.assertLessEqual(frame["requested_monotonic_ns"], frame["completed_monotonic_ns"])
                self.assertEqual(frame["sha256"], lane.baseline.sha256(
                    str(Path(recorder.dir) / f"f{frame['index']:06d}.png")))
            recorder.close()
        self.assertEqual(lane.TOUR_FPS, 2)
        self.assertEqual(lane.PLAY_FPS, 4)

    def test_failed_tour_capture_removes_owned_work_and_restores_command(self):
        original = lane.Recorder
        recorders = []
        now = [0.0]
        def advance(seconds):
            now[0] += seconds
        def construct(qmp, directory):
            recorder = original(qmp, directory, timeout=0.02)
            recorder.thread = SimpleNamespace(start=lambda: None, ident=None)
            recorder.stop.wait = advance
            recorders.append(recorder)
            return recorder
        command = lambda *args, **kwargs: None
        qmp = SimpleNamespace(cmd=command, keys=lambda *args, **kwargs: None)
        with tempfile.TemporaryDirectory() as directory:
            with patch.object(lane, "Recorder", construct), patch.object(lane.subprocess, "run"), \
                    patch.object(lane.time, "sleep", lambda delay: None), \
                    patch.object(lane.time, "monotonic", lambda: now[0]):
                with self.assertRaises(TimeoutError):
                    lane.run_tour(qmp, directory, "unused")
            self.assertGreaterEqual(now[0], recorders[0].timeout)
            self.assertFalse((Path(directory) / "tour/.work").exists())
            self.assertIs(qmp.cmd, command)
            self.assertEqual(recorders[0].stills, {})



def tour_frame(fill, boxes=()):
    """A WIDTH x HEIGHT RGB frame: fill, then (x0, y0, x1, y1, rgb) boxes."""
    w = lane.WIDTH
    px = bytearray(bytes(fill) * (w * lane.HEIGHT))
    for x0, y0, x1, y1, rgb in boxes:
        row = bytes(rgb) * (x1 - x0)
        for y in range(y0, y1):
            px[(y * w + x0) * 3:(y * w + x1) * 3] = row
    return bytes(px)


def tour_png(pixels):
    """Encode real RGB PNG bytes so confirmation consumes the retained image."""
    import struct
    import zlib
    def chunk(kind, data):
        return (struct.pack(">I", len(data)) + kind + data
                + struct.pack(">I", zlib.crc32(kind + data) & 0xffffffff))
    stride = lane.WIDTH * 3
    raw = b"".join(b"\0" + pixels[start:start + stride]
                   for start in range(0, len(pixels), stride))
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", lane.WIDTH, lane.HEIGHT, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


class TourViewPredicates(unittest.TestCase):
    GREY, NAVY, WHITE = (36, 36, 40), (8, 24, 52), (250, 250, 250)
    WINDOWS = (190, 140, 1085, 690, WHITE)
    SWITCHER = [WINDOWS, (358, 307, 922, 492, GREY), (376, 325, 536, 425, WHITE),
                (584, 325, 696, 425, WHITE), (749, 325, 900, 425, WHITE)]

    def views(self, px):
        return [name for name in ("overview_windows_shown", "switcher_shown", "desktop_shown")
                if getattr(lane, name)(px)]

    def test_overview_with_window_previews(self):
        frame = tour_frame(self.GREY, [(180, 108, 1100, 660, self.NAVY), (440, 420, 840, 670, self.WHITE)])
        self.assertEqual(self.views(frame), ["overview_windows_shown"])

    def test_search_and_app_grid_are_not_the_window_overview(self):
        icons = [(x, y, x + 48, y + 48, (200, 60, 40)) for x in range(170, 1110, 125) for y in (270, 395)]
        self.assertEqual(self.views(tour_frame(self.GREY, icons)), [])
        self.assertEqual(self.views(tour_frame(self.GREY)), [])

    def test_switcher_island_over_windows(self):
        self.assertEqual(self.views(tour_frame(self.NAVY, self.SWITCHER)), ["switcher_shown"])

    def test_desktop_and_calendar_are_not_the_switcher(self):
        self.assertEqual(self.views(tour_frame(self.NAVY, [self.WINDOWS])), ["desktop_shown"])
        calendar = tour_frame(self.NAVY, [(263, 38, 1017, 531, self.GREY)])
        self.assertEqual(self.views(calendar), ["desktop_shown"])

    def test_await_still_waits_for_the_view_and_flags_one_that_never_appears(self):
        header = f"P6\n{lane.WIDTH} {lane.HEIGHT}\n255\n".encode()
        probes = [tour_frame(self.NAVY, [self.WINDOWS]), tour_frame(self.NAVY, self.SWITCHER)]
        def command(name, **args):
            path = Path(args["filename"])
            if path.name == "probe.ppm":
                path.write_bytes(header + (probes.pop(0) if len(probes) > 1 else probes[0]))
            else:
                path.write_bytes(tour_png(probes[-1]))
        now = [0.0]
        real_sleep = lane.time.sleep
        def advance(seconds):
            # Patching lane.time patches the process-wide time module. Only
            # the lane's own polling advances the fake clock; library waits,
            # such as Python 3.12 subprocess.wait() reaping ffmpeg in a
            # time.sleep() loop, sleep for real. Otherwise a slow ffmpeg exit
            # spins that loop and burns the whole fake await_still deadline.
            if sys._getframe(1).f_globals is vars(lane):
                now[0] += seconds
            else:
                real_sleep(seconds)
        # Polling time advances only at sleep boundaries, not while the host
        # writes a synthetic frame or schedules the test process.
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(lane.time, "monotonic", lambda: now[0]), \
                patch.object(lane.time, "sleep", advance):
            recorder = lane.Recorder(SimpleNamespace(cmd=command), directory,
                                     timeout=TourRecorderTests.SCHEDULING_TIMEOUT)
            self.assertTrue(recorder.await_still("alt-tab", lane.switcher_shown, timeout=5, settle=0))
            self.assertTrue(recorder.still_confirmations["alt-tab"]["confirmed"])
            self.assertTrue(recorder.still_confirmations["alt-tab"]["evidence"]["exact_png"])
            deadline = now[0] + 0.05
            self.assertFalse(recorder.await_still("overview-windows", lane.overview_windows_shown,
                                                  timeout=0.05, settle=0))
            self.assertGreaterEqual(now[0], deadline)
            self.assertEqual(recorder.stills, {"alt-tab": 0, "overview-windows": 1})
            self.assertEqual(recorder.unconfirmed, ["overview-windows"])
            self.assertEqual(sorted(p.name for p in Path(recorder.dir).iterdir()),
                             ["f000000.png", "f000001.png"])
            recorder.close()

    def test_matching_readiness_cannot_confirm_a_different_retained_png(self):
        header = f"P6\n{lane.WIDTH} {lane.HEIGHT}\n255\n".encode()
        ready = tour_frame(self.NAVY, self.SWITCHER)
        wrong = tour_png(tour_frame(self.NAVY, [self.WINDOWS]))
        def command(name, **args):
            Path(args["filename"]).write_bytes(
                header + ready if args["format"] == "ppm" else wrong)
        with tempfile.TemporaryDirectory() as directory:
            recorder = lane.Recorder(SimpleNamespace(cmd=command), directory)
            self.assertFalse(recorder.await_still("alt-tab", lane.switcher_shown, timeout=10, settle=0))
            receipt = recorder.still_confirmations["alt-tab"]
            self.assertTrue(receipt["evidence"]["exact_png"])
            self.assertFalse(receipt["confirmed"])
            self.assertEqual(recorder.unconfirmed, ["alt-tab"])
            self.assertEqual(recorder.n, 1)  # No retry can replace the missed frame.
            self.assertEqual(receipt["png_sha256"], lane.baseline.sha256(
                Path(recorder.dir) / "f000000.png"))
            recorder.close()

    def test_png_decode_budget_is_independent_of_the_view_window(self):
        pixels = tour_frame(self.NAVY, self.SWITCHER)
        header = f"P6\n{lane.WIDTH} {lane.HEIGHT}\n255\n".encode()
        def command(name, **args):
            Path(args["filename"]).write_bytes(
                header + pixels if args["format"] == "ppm" else tour_png(pixels))
        budgets = []
        real_run = lane.subprocess.run
        def spy(argv, **kwargs):
            if argv[0] == "ffmpeg":
                budgets.append(kwargs["timeout"])
            return real_run(argv, **kwargs)
        # The clock is frozen inside the window: a wall-clock 0.3 s window
        # also elapses whenever a loaded host is slow to take the still.
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(lane.time, "monotonic", lambda: 0.0), \
                patch.object(lane.subprocess, "run", spy):
            recorder = lane.Recorder(SimpleNamespace(cmd=command), directory)
            # A window this short left the decode milliseconds before; the
            # frame is retained inside it, so the decode keeps a full budget.
            self.assertTrue(recorder.await_still("alt-tab", lane.switcher_shown, timeout=0.3, settle=0))
            self.assertGreater(budgets[0], 9.0)
            self.assertTrue(recorder.still_confirmations["alt-tab"]["confirmed"])
            recorder.close()

    def test_a_slow_decode_of_a_still_captured_in_time_does_not_miss_the_view(self):
        # CI runs 43217494460, 43244398470: the switcher was ready and its
        # still captured inside the 10 s view, but ffmpeg got only the
        # leftover milliseconds to decode it (TimeoutExpired).
        header = f"P6\n{lane.WIDTH} {lane.HEIGHT}\n255\n".encode()
        pixels = tour_frame(self.NAVY, self.SWITCHER)
        def command(name, **args):
            Path(args["filename"]).write_bytes(
                header + pixels if args["format"] == "ppm" else tour_png(pixels))
        now = [0.0]
        real_run = lane.subprocess.run
        def slow_decode(argv, **kwargs):
            if argv[0] == "ffmpeg":
                now[0] += 20.0
            return real_run(argv, **kwargs)
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(lane.time, "monotonic", lambda: now[0]), \
                patch.object(lane.subprocess, "run", slow_decode):
            recorder = lane.Recorder(SimpleNamespace(cmd=command), directory)
            self.assertTrue(recorder.await_still("alt-tab", lane.switcher_shown, timeout=5, settle=0))
            receipt = recorder.still_confirmations["alt-tab"]
            self.assertTrue(receipt["evidence"]["within_deadline"])
            self.assertTrue(receipt["evidence"]["exact_png"])
            recorder.close()

    def test_exact_overview_png_is_confirmed_without_changing_calibrated_floors(self):
        pixels = tour_frame(self.GREY, [(180, 108, 1100, 660, self.NAVY),
                                       (440, 420, 840, 670, self.WHITE)])
        header = f"P6\n{lane.WIDTH} {lane.HEIGHT}\n255\n".encode()
        def command(name, **args):
            Path(args["filename"]).write_bytes(
                header + pixels if args["format"] == "ppm" else tour_png(pixels))
        with tempfile.TemporaryDirectory() as directory:
            recorder = lane.Recorder(SimpleNamespace(cmd=command), directory)
            self.assertTrue(recorder.await_still(
                "overview-windows", lane.overview_windows_shown, timeout=10, settle=0))
            self.assertEqual(recorder.unconfirmed, [])
            self.assertEqual(recorder.still_confirmations["overview-windows"]["png_sha256"],
                             lane.baseline.sha256(Path(recorder.dir) / "f000000.png"))
            recorder.close()


class TourPublicConfirmationTests(unittest.TestCase):
    """Fault-injected public observations, not native UI qualification."""

    CONTROLS = {
        "app-grid": [("frame", "App Grid")],
        "quick-settings": [("slider", "Volume"), ("push button", "Settings"), ("push button", "Lock Screen")],
        "calendar": [("push button", "Previous month"), ("push button", "Next month")],
        "lock": [("frame", "Lock Screen")],
    }

    def observation(self, card):
        return {"schema": 1, "method": "public-at-spi",
                "session": {"Id": "2", "User": "1000", "Type": "wayland", "Class": "user",
                            "Service": "gdm-password", "VTNr": "2"},
                "principal": {"pid": 123, "uid": 1000, "start_ticks": 42,
                              "executable": "/usr/bin/tuna-shell-gtk",
                              "display": "wayland-0", "session_id": "2"},
                "atspi": {"owner": ":1.5", "bus_pid": 123, "bus_uid": 1000},
                "controls": [{"role": role, "label": label, "showing": True, "visible": True,
                              "extents": [10, 10, 300, 200]} for role, label in self.CONTROLS[card]],
                "started_monotonic_ns": 100, "completed_monotonic_ns": 200}

    def capture(self, card, change=None):
        events = []
        image = tour_png(tour_frame((8, 24, 52)))
        observations = [self.observation(card), self.observation(card)]
        if change is not None:
            change(observations)
        def command(name, **args):
            events.append(name)
            if name == "screendump":
                Path(args["filename"]).write_bytes(image)
        def observe(timeout):
            events.append("observe")
            return observations.pop(0)
        with tempfile.TemporaryDirectory() as directory:
            recorder = lane.Recorder(SimpleNamespace(cmd=command), directory)
            confirmed = recorder.public_still(card, observe)
            recorder.qmp.cmd("send-key")
            receipt = recorder.still_confirmations[card]
            self.assertEqual(receipt["png_sha256"],
                             lane.baseline.sha256(Path(recorder.dir) / "f000000.png"))
            self.assertEqual(receipt["frame_index"], 0)
            self.assertEqual(events, ["observe", "screendump", "observe", "send-key"])
            evidence = receipt["evidence"]
            self.assertLessEqual(evidence["before"]["completed_monotonic_ns"],
                                 receipt["capture_requested_monotonic_ns"])
            self.assertLessEqual(receipt["capture_completed_monotonic_ns"],
                                 evidence["after"]["requested_monotonic_ns"])
            self.assertEqual(recorder.unconfirmed, [] if confirmed else [card])
            recorder.close()
            return confirmed, receipt

    def test_real_quick_settings_accessible_lock_screen_label_confirms_exact_capture(self):
        self.assertTrue(self.capture("quick-settings")[0])
        def obsolete_label(values):
            for value in values:
                for control in value["controls"]:
                    if control["label"] == "Lock Screen":
                        control["label"] = "Lock"
        self.assertFalse(self.capture("quick-settings", obsolete_label)[0])

    def test_calendar_without_optional_events_card_still_has_positive_navigation(self):
        self.assertTrue(self.capture("calendar")[0])
        for label in ("Previous month", "Next month"):
            def missing(values, label=label):
                for value in values:
                    value["controls"] = [control for control in value["controls"] if control["label"] != label]
            with self.subTest(missing=label):
                self.assertFalse(self.capture("calendar", missing)[0])

    def test_each_public_hero_requires_positive_visible_capture_bracket(self):
        for card in self.CONTROLS:
            with self.subTest(card=card):
                self.assertTrue(self.capture(card)[0])
                for side in (0, 1):
                    self.assertFalse(self.capture(
                        card, lambda values, side=side: values[side].update(controls=[]))[0])

    def test_tags_private_state_and_unrelated_controls_are_not_confirmation(self):
        for card in self.CONTROLS:
            def wrong(values):
                for value in values:
                    value.update(tag=card, locked=True, overview_app_grid=True, controls=[
                        {"role": "push button", "label": "Take Screenshot", "showing": True,
                         "visible": True, "extents": [10, 10, 100, 100]}])
            with self.subTest(card=card):
                self.assertFalse(self.capture(card, wrong)[0])

    def test_changed_session_or_original_atspi_owner_rejects_the_frame(self):
        for key in ("session", "principal", "atspi"):
            with self.subTest(identity=key):
                self.assertFalse(self.capture("lock", lambda values: values[1].update({key: {}}))[0])

    def test_offscreen_hidden_and_zero_sized_controls_fail(self):
        for change in ({"showing": False}, {"visible": False}, {"extents": [0, 0, 0, 0]},
                       {"extents": [lane.WIDTH, 0, 100, 100]}):
            def wrong(values):
                values[1]["controls"][0].update(change)
            self.assertFalse(self.capture("app-grid", wrong)[0])

    def test_matching_but_missing_original_authority_is_not_public_ui_proof(self):
        for key in ("session", "principal", "atspi"):
            def wrong(values):
                for value in values:
                    value[key] = {}
            self.assertFalse(self.capture("lock", wrong)[0])

    def test_late_positive_snapshot_cannot_extend_confirmation_deadline(self):
        now, observations = [0.0], []
        image = tour_png(tour_frame((8, 24, 52)))
        def command(name, **args):
            Path(args["filename"]).write_bytes(image)
        def observe(timeout):
            observations.append(timeout)
            now[0] += 6
            return self.observation("lock")
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(lane.time, "monotonic", lambda: now[0]):
            recorder = lane.Recorder(SimpleNamespace(cmd=command), directory)
            self.assertFalse(recorder.public_still("lock", observe))
            self.assertEqual(len(observations), 2)
            self.assertLess(observations[1], observations[0])
            receipt = recorder.still_confirmations["lock"]
            self.assertFalse(receipt["evidence"]["within_deadline"])
            self.assertEqual(recorder.n, 1)
            self.assertEqual(recorder.unconfirmed, ["lock"])
            recorder.close()

    def test_missing_observer_preserves_diagnostic_but_never_confirms(self):
        image = tour_png(tour_frame((8, 24, 52)))
        def command(name, **args):
            Path(args["filename"]).write_bytes(image)
        with tempfile.TemporaryDirectory() as directory:
            recorder = lane.Recorder(SimpleNamespace(cmd=command), directory)
            self.assertFalse(recorder.public_still("app-grid", None))
            self.assertEqual(recorder.unconfirmed, ["app-grid"])
            self.assertEqual((Path(recorder.dir) / "f000000.png").read_bytes(), image)
            recorder.close()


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
    # tuna-rename: keep-end


class MediaVolumeAndLockRecords(unittest.TestCase):
    # Actual historical baseline-only output must fail rather than waive key behavior.
    STRICT_SERIAL = ("\n".join([
        "tuna-vm-health: audio-hda ready",
        "tuna-vm-health: volume=0.40",
        "tuna-vm-health: volume=0.46",
        "tuna-vm-health: volume=0.40",
        "tuna-vm-health: volume=0.40 [MUTED]",
        "tuna-vm-health: volume=0.40",
    ]) + "\n")
    BASELINE_SERIAL = ("tuna-vm-health: audio-hda ready\n"
                       "tuna-vm-health: volume=0.40\n")

    def verdict(self, text):
        return lane.media_volume_ok(text)

    def test_sheared_lock_result_record_reassembles(self):
        # Run 38855306157 serial: one shell eprintln! split across records.
        serial = "\n".join([
            "[  330.422991] gdm-wayland-session[1104]: tuna-shell-gtk: lock password submitted",
            "[  330.424643] gdm-wayland-session[1108]: tuna-ibus-bridge: text field left",
            "[  330.439349] gdm-wayland-session[1104]: tuna-shell-gtk: lock command result applied=",
            "[  330.441502] gdm-wayland-session[957]: tuna-compositor: lock authentication retired",
            "[  330.443201] gdm-wayland-session[1104]: false",
            '[  330.444105] gdm-wayland-session[957]: {"',
            "[  330.444875] gdm-wayland-session[1104]:  request_id=",
            "[  330.445852] gdm-wayland-session[957]: applied",
            "[  330.446000] gdm-wayland-session[1104]: 55",
        ])
        records = lane.session_records(serial)
        self.assertIn("tuna-shell-gtk: lock command result applied=false request_id=55", records)
        self.assertIn("tuna-shell-gtk: lock password submitted", records)
        self.assertIn("tuna-compositor: lock authentication retired{\"applied", records)

    def test_unsheared_true_result_never_reads_as_refusal(self):
        records = lane.session_records(
            "[ 1.0] gdm-wayland-session[1104]: tuna-shell-gtk: lock command result applied=true request_id=7")
        self.assertFalse(any("applied=false" in line for line in records))

    def test_media_volume_strict_sequence_passes(self):
        ok, detail = self.verdict(self.STRICT_SERIAL)
        self.assertTrue(ok)
        self.assertNotIn("predates", detail)

    def test_media_volume_rejects_historical_baseline_only(self):
        ok, detail = self.verdict(self.BASELINE_SERIAL)
        self.assertFalse(ok)
        self.assertNotIn("predates", detail)

    def test_media_volume_rejects_missing_or_out_of_order_key_transitions(self):
        for text in (self.STRICT_SERIAL.replace("volume=0.46", "volume=0.40"),
                     self.STRICT_SERIAL.replace(" [MUTED]", ""),
                     self.STRICT_SERIAL.replace("volume=0.46", "volume=0.47"),
                     self.BASELINE_SERIAL + self.STRICT_SERIAL):
            with self.subTest(text=text):
                self.assertFalse(self.verdict(text)[0])

    def test_media_volume_requires_hda_and_baseline(self):
        ok, _ = self.verdict("tuna-vm-health: volume=0.40\n")
        self.assertFalse(ok)
        ok, _ = self.verdict("tuna-vm-health: audio-hda ready\n")
        self.assertFalse(ok)


class InterleavedShellStartup(unittest.TestCase):
    # Run 38102898073 repeat-04: serial/journal interleaving sheared the
    # shell's keybindings payload onto later records, leaving a bare
    # `tuna-shell-gtk: keybindings:` line that the old trailing-space
    # SHELL_RE missed (900 s harness hang; artifact 11689550567).
    FIXTURE = Path(__file__).resolve().parent / "fixtures" / "vm-lane-interleaved-shell-startup.log"

    def test_split_startup_prefix_is_recognized(self):
        text = self.FIXTURE.read_text()
        self.assertIsNotNone(lane.SHELL_RE.search(text))

    def test_unsplit_startup_line_still_matches(self):
        text = "tuna-shell-gtk: keybindings: 82 grabs, maximize on [\"<Super>Up\"]\n"
        self.assertIsNotNone(lane.SHELL_RE.search(text))

    def test_supervision_exhausted_still_rejects(self):
        text = self.FIXTURE.read_text() + lane.EXHAUSTED + "\n"
        shell = lane.SHELL_RE.search(text)
        self.assertTrue(shell)
        self.assertFalse(bool(shell) and lane.EXHAUSTED not in text)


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
        # modules (#1003) serve only the current build's `autotz` profile; the
        # app-integration helper serves only the current build's
        # --app-integration boot (the lane refuses it with --published); the
        # colour consumer serves only the `colour` profile, whose
        # Containerfile.colour layer installs it from the native colour overlay.
        # The Core app modules serve only the native-core-apps row, whose
        # separate layer (Containerfile.core-apps, #1004) installs them over
        # the ordinary fixture. V-RETENTION's timer shim (#356) serves only the
        # current build's lifecycle.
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
                                              "/usr/libexec/tuna-native-session",
                                              "/usr/libexec/tuna-vm-app-integration",
                                              "/usr/libexec/tuna-vm-retention-tick.so",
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

    def test_current_build_runs_tunaos_tuna_flavor_gdm_steps_in_manifest_order(self):
        containerfile = self.fixture("Containerfile")
        steps = ["tuna-greeter.sh", "tuna-gdm-default-session.sh", "tuna-hide-other-sessions.sh"]
        positions = [containerfile.index(f"bash /tmp/tunaos/{step}") for step in steps]
        self.assertEqual(positions, sorted(positions))
        self.assertLess(containerfile.index("Name=Tuna Desktop/'"), positions[0])
        self.assertLess(positions[-1], containerfile.index("> /usr/share/tuna-vm/shipped-payload.sha256"))
        self.assertEqual(sorted(p.name for p in (Path(__file__).resolve().parents[2]
                                                 / "packaging/marlin/vm-lane/tunaos").iterdir()), sorted(steps))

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
            self.assertEqual(run("gdm-greeter"), "")
            self.assertFalse((runtime / "tuna-vm-orca-token").exists())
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

    def probe(self, processes):
        """Run the lifecycle's greeter_processes on a scratch /proc."""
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
                return "".join(f"{pid}\n" for pid, comm, *_ in processes if comm == args[4])
            import pathlib as real_pathlib
            fake_pathlib = SimpleNamespace(Path=lambda path: proc / str(path).removeprefix("/proc/")
                                           if str(path).startswith("/proc/") else real_pathlib.Path(path))
            scope = lifecycle_scope("greeter_process", "greeter_processes", "COMPOSITOR_COMM", "COMPOSITOR",
                                    "GREETER", PREFIX="tuna", call=fake_call)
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


class WaylandZeroGate(unittest.TestCase):
    """V-WAYLAND-0: the installed login session is wayland-0, as GNOME's is."""

    def records(self, displays):
        records = {}
        owner = {} if displays is None else {"wayland_display": displays}
        lane.record_wayland_0(owner, lambda name, ok, detail: records.__setitem__(name, (ok, detail)))
        return records["V-WAYLAND-0"]

    def test_compositor_and_shell_on_wayland_0_pass(self):
        ok, detail = self.records({"compositor": ["wayland-0"], "shell": ["wayland-0"]})
        self.assertTrue(ok, detail)

    def test_a_pid_named_or_unread_socket_fails(self):
        for displays in ({"compositor": ["tuna-nested-872"], "shell": ["tuna-nested-872"]},
                         {"compositor": ["wayland-0"], "shell": ["wayland-1"]},
                         {"compositor": ["wayland-0", "wayland-1"], "shell": ["wayland-0"]},
                         {"compositor": None, "shell": None}, None):
            with self.subTest(displays=displays):
                self.assertFalse(self.records(displays)[0])


COLOUR_HELPER = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-colour"


class ColourHelper(unittest.TestCase):
    """tuna-vm-colour's host-socket discovery and its bounded failure record."""

    def setUp(self):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_colour", str(COLOUR_HELPER))
        self.helper = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.helper)

    def listen(self, path):
        import socket
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(listener.close)
        listener.bind(str(path))
        listener.listen()
        return listener

    def test_host_socket_is_the_compositors_own_not_pipewires(self):
        # Run 46168714592: PipeWire locks pipewire-0 and pipewire-0-manager
        # with `.lock` siblings too, so `.lock` alone found three sockets.
        runtime = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, runtime)
        self.listen(runtime / "wayland-0")
        (runtime / "wayland-0.lock").touch()
        self.listen(runtime / "bus")  # Listening, but not a Wayland socket.
        pipewire = subprocess.Popen(
            [sys.executable, "-c", "import pathlib, socket, sys\n"
             "runtime = pathlib.Path(sys.argv[1])\n"
             "listeners = []\n"
             "for name in ('pipewire-0', 'pipewire-0-manager'):\n"
             "    listener = socket.socket(socket.AF_UNIX)\n"
             "    listener.bind(str(runtime / name))\n"
             "    listener.listen()\n"
             "    (runtime / (name + '.lock')).touch()\n"
             "    listeners.append(listener)\n"
             "print('ready', flush=True)\n"
             "sys.stdin.read()\n", str(runtime)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(pipewire.wait, 5)
        self.addCleanup(pipewire.stdin.close)
        self.assertEqual(pipewire.stdout.readline(), "ready\n")
        pipewire.stdout.close()
        self.assertEqual(self.helper.host_sockets(os.getpid(), runtime), [runtime / "wayland-0"])
        self.assertEqual(sorted(self.helper.host_sockets(pipewire.pid, runtime)),
                         [runtime / "pipewire-0", runtime / "pipewire-0-manager"])

    def transport(self, output):
        import contextlib
        actor = lane.guest_agent.GuestAgent.__new__(lane.guest_agent.GuestAgent)
        failure = {"exited": True, "exitcode": 1, "out-data": base64.b64encode(output.encode()).decode()}
        log = io.StringIO()
        with contextlib.redirect_stdout(log), patch.object(actor, "command", side_effect=[{"pid": 10}, failure]):
            with self.assertRaises(RuntimeError) as caught:
                actor.run("colour", "init", "{}")
        return str(caught.exception), log.getvalue()

    def test_failure_record_names_the_failing_check_and_the_host_logs_it(self):
        try:
            self.helper.parse("init", json.dumps({"nonce": "private"}))
        except ValueError as error:
            record = self.helper.failure_record("init", error)
        self.assertEqual(set(record), {"operation", "exception_type", "frames"})
        self.assertEqual((record["operation"], record["exception_type"]), ("init", "ValueError"))
        self.assertEqual([name for name, _ in record["frames"]], ["parse"])
        lines = COLOUR_HELPER.read_text().splitlines()
        self.assertIn("exact action schema required", lines[record["frames"][0][1] - 1])
        self.assertNotIn("private", json.dumps(record))
        self.assertTrue(lane.guest_agent.valid_colour_error(record))
        message, log = self.transport(json.dumps({"colour_error": record}))
        self.assertEqual(message, "guest lifecycle colour failed (exit=1): " + json.dumps(record))
        self.assertEqual(log, "tuna-vm-lane: colour failure " + json.dumps(record) + "\n")

    def test_failed_helper_prints_only_its_record(self):
        result = subprocess.run([sys.executable, str(COLOUR_HELPER), "init"],
                                capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 1)
        record = json.loads(result.stdout)["colour_error"]
        self.assertEqual((record["operation"], record["exception_type"]), ("init", "RuntimeError"))
        self.assertEqual([name for name, _ in record["frames"]], ["main"])
        self.assertEqual(json.loads(result.stdout), {"colour_error": record})

    def test_host_rejects_unknown_textual_or_unbounded_records(self):
        record = {"operation": "init", "exception_type": "FileNotFoundError", "errno": 2,
                  "frames": [["main", 480], ["initialize", 160]]}
        self.assertTrue(lane.guest_agent.valid_colour_error(record))
        generic = "guest lifecycle colour failed (exit=1)"
        invalid = [None, [], {}, {**record, "message": "private"}, {**record, "operation": "private"},
                   {**record, "exception_type": "private"}, {**record, "errno": -1}, {**record, "errno": True},
                   {**{k: v for k, v in record.items() if k != "errno"}, "exception_type": "RuntimeError", "errno": 2},
                   {k: v for k, v in record.items() if k != "frames"}, {**record, "frames": "private"},
                   {**record, "frames": [["private text", 1]]}, {**record, "frames": [["main", 0]]},
                   {**record, "frames": [["main", 1]] * 17}]
        for value in invalid:
            with self.subTest(value=value):
                self.assertEqual(self.transport(json.dumps({"colour_error": value}))[0], generic)
        self.assertEqual(self.transport(json.dumps({"colour_error": record, "extra": "private"}))[0], generic)


class OrcaLogoutRetirement(unittest.TestCase):
    """#836: the compositor's session-end receipt for its own Orca group."""
    RECEIPT = ("tuna-compositor: screen reader retired pid=21699 terminated=true "
               "exited_in_grace=false reaped=true elapsed_ms=2004")

    def test_compositor_format_matches_the_lane_receipt(self):
        source = (Path(__file__).resolve().parents[2] / "crates/compositor/src/orca.rs").read_text()
        self.assertIn('"tuna-compositor: screen reader retired pid={} terminated={} exited_in_grace={} '
                      'reaped={} elapsed_ms={}"', source)
        runtime = (Path(__file__).resolve().parents[2] / "crates/compositor/src/runtime.rs").read_text()
        teardown = runtime[runtime.index("impl Drop for Runtime"):]
        body = teardown[teardown.index("fn drop(&mut self) {") + len("fn drop(&mut self) {"):]
        # The reader goes first, before any other teardown work.
        self.assertEqual([line.strip() for line in body.splitlines()
                          if line.strip() and not line.strip().startswith("//")][0], "self.orca.shutdown();")

    def test_exact_reaped_receipt_for_the_original_reader(self):
        trace = "\n".join(["[ 535.1] gdm-wayland-session[912]: tuna-compositor: modifier super keycode=125 pressed=false",
                           "[ 537.1] gdm-wayland-session[912]: " + self.RECEIPT])
        self.assertEqual(lane.orca_logout_retirement(trace, 21699),
                         {"pid": 21699, "terminated": True, "exited_in_grace": False,
                          "reaped": True, "elapsed_ms": 2004})
        sheared = ("[ 537.1] gdm-wayland-session[912]: tuna-compositor: screen reader retired pid=21699 terminated=\n"
                   "[ 537.1] gdm-wayland-session[1164]: tuna-shell-gtk: unrelated\n"
                   "[ 537.1] gdm-wayland-session[912]: true exited_in_grace=false reaped=true elapsed_ms=2004")
        self.assertEqual(lane.orca_logout_retirement(sheared, 21699)["elapsed_ms"], 2004)

    def test_missing_unreaped_foreign_duplicate_or_malformed_receipt_refused(self):
        line = "[ 537.1] gdm-wayland-session[912]: "
        for trace in ["", line + self.RECEIPT.replace("reaped=true", "reaped=false"),
                      line + self.RECEIPT.replace("pid=21699", "pid=21700"),
                      line + self.RECEIPT + "\n" + line + self.RECEIPT,
                      line + self.RECEIPT + " extra",
                      line + self.RECEIPT.replace("terminated=true", "terminated=yes"),
                      "[ 537.1] other[912]: " + self.RECEIPT]:
            with self.subTest(trace=trace):
                self.assertIsNone(lane.orca_logout_retirement(trace, 21699))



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


class HealthProbeWindow(unittest.TestCase):
    """Run 41091885419: GDM login took 150 s (selection attempt 3), so the
    probes' 120 s window, counted from boot, expired before the user bus
    existed and V-CALENDAR and every V-PORTAL check failed spuriously."""
    HEALTH = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-health"

    def run_health(self, login_after_sleeps):
        import socket
        # Execute the shipped shell, but advance guest time using functions in
        # that same process. Hundreds of sleep/cat stub processes used to make
        # this fixture exceed 120 host seconds under load.
        fixture = r'''
sleeps=0
sleep() {
    # The final observation loop is outside the startup-window regression.
    [[ "$1" == 1 ]] && return 1
    sleeps=$((sleeps + 1))
    if (( sleeps == LOGIN_AFTER_SLEEPS )); then
        command mv "$XDG_RUNTIME_DIR/pending-bus" "$XDG_RUNTIME_DIR/bus"
    fi
}
timeout() { shift; "$@"; }
gdbus() { [[ -S "$XDG_RUNTIME_DIR/bus" ]]; }
wpctl() {
    # Establish audio immediately rather than exercising its 60-attempt loop.
    [[ "$1" == inspect ]] && printf 'node.name = "alsa_output.fixture"\n'
}
source "$1"
printf 'fixture: startup sleeps=%s\n' "$sleeps"
'''
        with tempfile.TemporaryDirectory() as directory, \
                socket.socket(socket.AF_UNIX) as bus:
            runtime = Path(directory)
            # -S still observes a real socket. Login publishes it at the
            # controlled guest-time boundary, using just one external rename.
            bus.bind(str(runtime / "pending-bus"))
            env = {"PATH": "/usr/bin:/bin", "XDG_RUNTIME_DIR": str(runtime),
                   "LOGIN_AFTER_SLEEPS": str(login_after_sleeps)}
            return subprocess.run(["bash", "-c", fixture, "health-probe-fixture", str(self.HEALTH)],
                                  env=env, capture_output=True, text=True,
                                  check=True, timeout=10).stdout

    def test_probe_window_starts_at_login_not_boot(self):
        output = self.run_health(login_after_sleeps=150)
        # 150 two-second guest sleeps exceed the probes' 120-second budget;
        # all five must nevertheless start with a fresh window after login.
        self.assertIn("fixture: startup sleeps=150", output)
        for name in ("calendar", "portal", "portal-gnome", "portal-screenshot", "portal-screencast"):
            self.assertIn(f"tuna-vm-health: {name} ready", output)
        self.assertNotIn("failed", output)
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
        self.poisoned = False
        self.privacy = {"disable-camera": "false", "disable-microphone": "false",
                        "old-files-age": "uint32 30", "remove-old-trash-files": "false"}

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
        pass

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

    def run(self, action, *arguments):
        if self.clock < self.down_until or self.exit_code is not None:
            self.clock += 0.3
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
        assert not self.poisoned, "a poisoned guest agent connection was used again"
        return super().run(action, *arguments)


class ConfirmedPowerGates(unittest.TestCase):
    """#1210: V-RESTART and V-POWER-OFF, from the state V-LOCKDOWN leaves."""

    def drive(self, fault=None, receipt=None, published=False):
        def connect(_path):
            guest.poisoned = False
            return guest
        with tempfile.TemporaryDirectory() as out:
            os.mkdir(os.path.join(out, "lifecycle"))
            serial = os.path.join(out, "serial.log")
            Path(serial).write_text("")
            guest, recorded = FakePowerGuest(serial, fault, receipt), {}
            guest.frame = lambda path: None
            def record(gate, ok, detail):
                self.assertNotIn(gate, recorded, "one verdict per gate")
                recorded[gate] = (ok, detail)
            with patch.object(lane, "time", guest), \
                    patch.object(lane.guest_agent, "GuestAgent", connect), \
                    patch.object(lane, "await_login", lambda agent, _deadline: (agent.logged_in, None)):
                lane.run_confirmed_power_gates(guest, "unused.sock", out, serial, guest, record, published=published)
            evidence = json.loads(Path(out, "lifecycle", "confirmed-power.json").read_text())
        self.assertEqual(set(recorded),
                         set(lane.CONFIRMED_POWER_GATES) | (set() if published else {"V-PRIVACY-PERSIST"}))
        return guest, recorded, evidence

    def test_both_gates_pass_from_the_session_lockdown_left_logged_in(self):
        _, recorded, evidence = self.drive()
        self.assertTrue(recorded["V-RESTART"][0], recorded)
        self.assertTrue(recorded["V-POWER-OFF"][0], recorded)
        self.assertEqual(evidence, {"lane_boot": "boot-1", "before_restart": "boot-2",
                                    "after_restart": "boot-3", "qemu_exit": 0})

    def test_privacy_keys_are_read_back_after_the_restart_and_restored(self):
        """#356: on the source-built image only."""
        guest, recorded, _ = self.drive()
        self.assertTrue(recorded["V-PRIVACY-PERSIST"][0], recorded)
        self.assertIn("boot-2 -> boot-3", recorded["V-PRIVACY-PERSIST"][1])
        self.assertEqual(guest.privacy, FakePowerGuest(None).privacy)
        _, recorded, _ = self.drive(published=True)
        self.assertTrue(recorded["V-POWER-OFF"][0], recorded)

    def test_a_failed_privacy_probe_costs_neither_power_gate_its_verdict(self):
        _, recorded, _ = self.drive("privacy-probe-hangs")
        self.assertFalse(recorded["V-PRIVACY-PERSIST"][0])
        self.assertIn("TimeoutError", recorded["V-PRIVACY-PERSIST"][1])
        self.assertTrue(recorded["V-RESTART"][0], recorded)
        self.assertTrue(recorded["V-POWER-OFF"][0], recorded)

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


class VirglScanoutCapture(unittest.TestCase):
    """The colour profile's screendump reads the X screen QEMU presented on."""

    def grab(self, size, fmt):
        def ffmpeg(command, **_):
            output = command[-1]
            if "x11grab" in command:
                self.assertEqual(command[command.index("-i") + 1], ":7")
                self.assertEqual(command[command.index("-draw_mouse") + 1], "0")
                Path(output).write_bytes(b"P6\n%d %d\n255\n" % size + bytes(size[0] * size[1] * 3))
            else:
                self.assertEqual(command[command.index("-i") + 1], output.replace(".x11.png", ".x11.ppm"))
                Path(output).write_bytes(b"\x89PNG")
            return subprocess.CompletedProcess(command, 0)
        directory = tempfile.mkdtemp()
        path = os.path.join(directory, "frame." + fmt)
        with patch.dict(os.environ, {"DISPLAY": ":7"}), patch.object(lane.subprocess, "run", ffmpeg):
            lane.X11ScanoutQmp.cmd(object.__new__(lane.X11ScanoutQmp), "screendump", filename=path, format=fmt)
        return path, sorted(os.listdir(directory))

    def test_screendump_writes_the_requested_format_without_staging_leftovers(self):
        path, files = self.grab((lane.WIDTH, lane.HEIGHT), "ppm")
        self.assertEqual(lane.read_ppm(path)[:2], (lane.WIDTH, lane.HEIGHT))
        self.assertEqual(files, ["frame.ppm"])
        path, files = self.grab((lane.WIDTH, lane.HEIGHT), "png")
        self.assertEqual(Path(path).read_bytes(), b"\x89PNG")
        self.assertEqual(files, ["frame.png"])

    def test_a_screen_other_than_the_scanout_mode_is_refused_not_resampled(self):
        with self.assertRaisesRegex(RuntimeError, "stretched"):
            self.grab((lane.WIDTH * 2, lane.HEIGHT), "png")

    def test_other_commands_still_go_to_qmp(self):
        sent = []
        with patch.object(lane.baseline.Qmp, "cmd", lambda self, command, **args: sent.append(command)):
            lane.X11ScanoutQmp.cmd(object.__new__(lane.X11ScanoutQmp), "send-key", keys=[])
        self.assertEqual(sent, ["send-key"])

    def test_only_the_virgl_profile_reads_the_x_screen(self):
        source = (Path(__file__).resolve().parents[1] / "tuna-vm-lane").read_text()
        self.assertIn('display = "gtk,gl=on,full-screen=on"', source)
        self.assertIn('(X11ScanoutQmp if a.profile == "colour" else baseline.Qmp)(qmp_path)', source)
        self.assertIn('if profile == "colour":\n        fill_x11_screen(vm)', source)

    def test_the_qemu_window_is_sized_to_the_screen_or_the_vm_is_retired(self):
        calls, killed = [], []
        vm = SimpleNamespace(kill=lambda: killed.append(True))
        with patch.object(lane.subprocess, "run", lambda command, **_: calls.append(command)):
            lane.fill_x11_screen(vm)
        self.assertEqual(calls, [["xdotool", "search", "--sync", "--onlyvisible", "--name", "^QEMU",
                                  "windowmove", "%@", "0", "0",
                                  "windowsize", "%@", str(lane.WIDTH), str(lane.HEIGHT)]])
        self.assertEqual(killed, [])

        def never_mapped(command, **_):
            raise subprocess.TimeoutExpired(command, 30)
        with patch.object(lane.subprocess, "run", never_mapped), \
                self.assertRaisesRegex(RuntimeError, "never filled the X screen"):
            lane.fill_x11_screen(vm)
        self.assertEqual(killed, [True])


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


class NoUpdater(unittest.TestCase):
    """V-NO-UPDATER: no gate may depend on the time of day. In marlin-vm run
    46218930518 Marlin's uupd.timer (OnCalendar=*-*-* 04:00:00) fired in the
    guest during the gates; its failed update's critical banner broke
    V-WINDOW-MENU and eight later gates."""
    FIXTURES = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane"
    # Lines from that run's serial journal.
    RUN_46218930518 = (
        "[  657.659942] systemd[1]: Starting Universal Blue Update Oneshot Service...\n"
        '[  664.249117] uupd[39651]: {"level":"ERROR","msg":"module_fail","module":"system"}\n'
        "[  664.281873] systemd[1]: uupd.service: Triggering OnFailure= dependencies.\n"
        "[  664.283997] systemd[1]: Created slice Slice /system/tunaos-uupd-notify.\n"
        "[  664.349517] (notify-send)[40106]: pam_unix(login:session): session opened for user "
        "tuna-test(uid=1000) by tuna-test(uid=0)\n")
    # The lane's own notifications and timers, as every run logs them.
    QUIET = ("[  729.742998] qemu-ga[695]: info: guest-exec called: \"/usr/libexec/tuna-vm-lifecycle gates-notify "
             "send 2d34daea Tuna VM Gates first banner\"\n"
             "[  664.741825] runuser[40137]: pam_unix(runuser:session): session opened for user tuna-test(uid=1000)\n"
             "[  859.119869] systemd[1]: tuna-vm-suspend.timer: Deactivated successfully.\n"
             # Run 46226281613 (marlin-vm-autotz): QGA logs the lane's own query.
             "[  124.179176] qemu-ga[694]: info: guest-exec called: \"/usr/libexec/tuna-vm-lifecycle updaters "
             "uupd.timer uupd.service tunaos-uupd-notify@uupd.service.service --user podman-auto-update.timer\"\n")

    @staticmethod
    def unit(name, load="masked", active="inactive", entered="0", exited="0", restarts="0"):
        row = {"Id": name, "LoadState": load, "ActiveState": active,
               "ActiveEnterTimestampMonotonic": entered, "InactiveExitTimestampMonotonic": exited}
        if name.endswith(".service"):
            row["NRestarts"] = restarts
        return row

    @staticmethod
    def timer(name, unit, active="active", fired="0", load="loaded"):
        return {"Id": name, "Unit": unit, "LoadState": load, "ActiveState": active,
                "LastTriggerUSecMonotonic": fired}

    def observed(self):
        """The masked test layer's guest after a lifecycle run."""
        units = [self.unit(name) for name in lane.UPDATER_UNITS]
        units += [self.unit(name, load="loaded") for name in lane.UPDATE_NOTIFIER_UNITS]
        timers = [self.timer(name, name.replace(".timer", ".service")) for name in
                  ("archlinux-keyring-wkd-sync.timer", "man-db.timer", "shadow.timer", "tunaos-countme.timer")]
        timers += [self.timer("systemd-tmpfiles-clean.timer", "systemd-tmpfiles-clean.service", fired="900123456"),
                   self.timer("uupd.timer", "", active="inactive", load="masked")]
        return {"units": units, "timers": timers, "user_timers": ["podman-auto-update.timer"],
                "user_units": {"podman-auto-update.service": "masked", "podman-auto-update.timer": "masked"}}

    def test_masked_updaters_and_vetted_timers_pass(self):
        self.assertEqual(lane.updater_problems(self.observed(), self.QUIET), [])

    def test_run_46218930518_fails(self):
        observed = self.observed()
        observed["units"] = [self.unit("uupd.timer", load="loaded", active="active", entered="12388600", exited="12388600"),
                             self.unit("uupd.service", load="loaded", active="failed", entered="0",
                                       exited="657659942", restarts="3")]
        observed["units"] += [row for row in self.observed()["units"] if row["Id"] not in ("uupd.timer", "uupd.service")]
        observed["timers"][-1] = self.timer("uupd.timer", "uupd.service", fired="657000000")
        problems = lane.updater_problems(observed, self.QUIET + self.RUN_46218930518)
        for expected in ("uupd.timer is loaded, not masked", "uupd.timer ran", "uupd.service ran",
                         "unvetted timer uupd.timer (starts uupd.service) fired", "3 updater journal line(s)"):
            self.assertTrue(any(expected in problem for problem in problems), (expected, problems))

    def test_the_journal_alone_fails(self):
        """An update notification in the journal fails even when systemd's
        state looks clean, whichever line shows it."""
        for line in self.RUN_46218930518.splitlines(keepends=True)[1:]:
            if "Triggering OnFailure" in line:
                continue
            with self.subTest(line=line):
                problems = lane.updater_problems(self.observed(), self.QUIET + line)
                self.assertEqual(len(problems), 1, problems)
                self.assertIn("1 updater journal line(s)", problems[0])

    def test_a_slipped_in_timer_fails_whether_armed_or_fired(self):
        for row in (self.timer("flatpak-system-update.timer", "flatpak-system-update.service"),
                    self.timer("rpm-ostreed-automatic.timer", "rpm-ostreed-automatic.service",
                               active="inactive", fired="4000000")):
            with self.subTest(timer=row["Id"]):
                observed = self.observed()
                observed["timers"].append(row)
                problems = lane.updater_problems(observed, self.QUIET)
                self.assertEqual(len(problems), 1, problems)
                self.assertIn(f"unvetted timer {row['Id']}", problems[0])
        # An unvetted timer that is neither armed nor fired runs nothing.
        observed = self.observed()
        observed["timers"].append(self.timer("fstrim.timer", "fstrim.service", active="inactive"))
        self.assertEqual(lane.updater_problems(observed, self.QUIET), [])

    def test_user_timers_must_be_masked_or_vetted(self):
        observed = self.observed()
        observed["user_timers"].append("bluefin-dynamic-wallpaper.timer")
        observed["user_units"]["bluefin-dynamic-wallpaper.timer"] = "enabled"
        self.assertIn("unvetted user timer bluefin-dynamic-wallpaper.timer is enabled",
                      lane.updater_problems(observed, self.QUIET))
        observed = self.observed()
        observed["user_units"]["podman-auto-update.timer"] = "enabled"
        self.assertEqual(lane.updater_problems(observed, self.QUIET),
                         ["user podman-auto-update.timer is enabled, not masked",
                          "unvetted user timer podman-auto-update.timer is enabled"])

    def test_missing_evidence_is_never_a_pass(self):
        self.assertTrue(lane.updater_problems({}, self.QUIET))
        observed = self.observed()
        observed["units"] = observed["units"][1:]
        self.assertEqual(lane.updater_problems(observed, self.QUIET), [f"{lane.UPDATER_UNITS[0]} was not read"])
        observed = self.observed()
        observed["timers"] = []
        self.assertEqual(lane.updater_problems(observed, self.QUIET), ["no system timers were read"])
        records = {}
        with tempfile.TemporaryDirectory() as out:
            lane.record_updaters({"error": "RuntimeError: guest-agent command guest-exec rejected"}, self.QUIET, out,
                                 lambda name, ok, detail: records.__setitem__(name, (ok, detail)))
            self.assertIn("error", json.loads(Path(out, "updaters.json").read_text()))
        self.assertFalse(records["V-NO-UPDATER"][0])
        self.assertIn("not read", records["V-NO-UPDATER"][1])
        with tempfile.TemporaryDirectory() as out:
            lane.record_updaters(self.observed(), self.QUIET, out,
                                 lambda name, ok, detail: records.__setitem__(name, (ok, detail)))
        self.assertTrue(records["V-NO-UPDATER"][0], records)

    def test_both_test_layers_mask_every_checked_updater(self):
        for name in ("Containerfile", "Containerfile.published"):
            with self.subTest(fixture=name):
                source = (self.FIXTURES / name).read_text()
                system = re.findall(r"&& systemctl mask ([^\\\n]+)", source)
                user = re.findall(r"&& systemctl --global mask ([^\\\n]+)", source)
                masked = {unit for line in system for unit in line.split()}
                self.assertLessEqual(set(lane.UPDATER_UNITS), masked)
                self.assertEqual([tuple(line.split()) for line in user], [lane.USER_UPDATER_UNITS])

    def test_the_lane_asks_the_guest_for_every_checked_unit(self):
        agent = unittest.mock.Mock()
        agent.run.return_value = {"units": []}
        with patch.object(lane.guest_agent, "GuestAgent", return_value=agent):
            self.assertEqual(lane.observe_updaters("/agent"), {"units": []})
        agent.run.assert_called_once_with("updaters", *lane.UPDATER_UNITS, *lane.UPDATE_NOTIFIER_UNITS,
                                          "--user", *lane.USER_UPDATER_UNITS)
        agent.close.assert_called_once_with()
        with patch.object(lane.guest_agent, "GuestAgent", side_effect=OSError("no socket")):
            self.assertEqual(lane.observe_updaters("/agent"), {"error": "OSError: no socket"})

    def test_guest_reads_systemd_state(self):
        source = self.FIXTURES / "tuna-vm-lifecycle"
        tree = ast.parse(source.read_text())
        wanted = {"UNIT_NAME", "UPDATER_PROPERTIES", "TIMER_PROPERTIES", "USER_UNIT_DIRS"}
        body = [node for node in tree.body
                if (isinstance(node, ast.Assign) and {getattr(t, "id", None) for t in node.targets} & wanted)
                or (isinstance(node, ast.FunctionDef) and node.name in ("systemctl_show", "updater_state"))]
        calls = []

        def call(*argv, check=True):
            calls.append(argv)
            if argv[:2] == ("systemctl", "list-units"):
                return json.dumps([{"unit": "man-db.timer"}, {"unit": "uupd.timer"}])
            if argv[:2] == ("systemctl", "show"):
                return "\n\n".join(f"Id={name}\nLoadState=masked\nNRestarts=0" for name in argv[3:])
            if argv[:3] == ("systemctl", "--global", "is-enabled"):
                self.assertFalse(check)
                return "masked" if argv[3].startswith("podman") else ""
            raise AssertionError(argv)
        with tempfile.TemporaryDirectory() as root:
            wants = Path(root, "etc/timers.target.wants")
            wants.mkdir(parents=True)
            (wants / "podman-auto-update.timer").symlink_to("/usr/lib/systemd/user/podman-auto-update.timer")
            Path(root, "lib/default.target.requires").mkdir(parents=True)
            (Path(root, "lib/default.target.requires") / "other.timer").touch()
            scope = {"re": re, "json": json, "pathlib": __import__("pathlib"), "call": call}
            exec(compile(ast.Module(body=body, type_ignores=[]), str(source), "exec"), scope)
            scope["USER_UNIT_DIRS"] = (str(Path(root, "etc")), str(Path(root, "lib")), str(Path(root, "absent")))
            state = scope["updater_state"](["uupd.service"], ["podman-auto-update.service"])
            self.assertTrue(scope["UNIT_NAME"].fullmatch("tunaos-uupd-notify@uupd.service.service"))
            self.assertFalse(scope["UNIT_NAME"].fullmatch("uupd.service; reboot"))
        self.assertEqual(state["units"], [{"Id": "uupd.service", "LoadState": "masked", "NRestarts": "0"}])
        self.assertEqual([row["Id"] for row in state["timers"]], ["man-db.timer", "uupd.timer"])
        self.assertEqual(state["user_timers"], ["other.timer", "podman-auto-update.timer"])
        self.assertEqual(state["user_units"], {"other.timer": "unknown", "podman-auto-update.service": "masked",
                                               "podman-auto-update.timer": "masked"})
        self.assertIn(("systemctl", "list-units", "--all", "--type=timer", "--output=json"), calls)


if __name__ == "__main__":
    unittest.main()
