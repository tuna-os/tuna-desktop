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


class PublishedAutomaticTimezone(unittest.TestCase):
    """#359: --profile autotz on the published image. Host routing only; no
    published run is claimed here."""
    BASE = ["tuna-vm-lane", "--profile", "autotz", "--disk", "original.raw", "--require-kvm"]

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.out = Path(scratch.name)

    def published(self, **changes):
        from vm_strip_image import PUBLISHED_SCOPE, inspected_members
        receipt = {"schema": 1, "acquisition": "published", "commit": "a" * 40, "harness_commit": "b" * 40,
                   "image_id": "sha256:" + "c" * 64, "base_image": "ghcr.io/tuna-os/marlin@sha256:" + "d" * 64,
                   "package": {"name": "tuna-desktop", "version": "1.0.0beta.5-1"},
                   "member_sha256": {name: "e" * 64 for name in inspected_members("autotz")},
                   "installed_signed_release_qualified": False, "scope": PUBLISHED_SCOPE}
        receipt.update(changes)
        # The nightly records Podman's bare image ID; the receipt's is canonical.
        return receipt, {"shipped_source_commit": "a" * 40, "release_harness_commit": "b" * 40,
                         "fixture_image_id": "c" * 64, "published_image": "ghcr.io/tuna-os/marlin@sha256:" + "d" * 64,
                         "shipped_tuna_package": "tuna-desktop 1.0.0beta.5-1"}

    def source_built(self):
        receipt = {"commit": "a" * 40, "capture_commit": "a" * 40, "image_id": "sha256:" + "b" * 64,
                   "base_image": "base@sha256:" + "c" * 64}
        return receipt, {"commit": "a" * 40, "test_image_id": "sha256:" + "b" * 64,
                         "base_image": "base@sha256:" + "c" * 64}

    def main(self, receipt, metas, *flags, login=None):
        """(exit status or None, login call, manifest or None, boots)"""
        path = self.out / "receipt.json"
        path.write_text(json.dumps(receipt))
        argv = self.BASE + ["--out", str(self.out / "lane"), "--strip-image", str(path), *flags]
        argv += [part for key, value in metas.items() for part in ("--meta", f"{key}={value}")]
        with patch.object(sys, "argv", argv), \
                patch.object(lane, "boot", return_value=(unittest.mock.Mock(), "qmp", "serial", True, "qga")) as boot, \
                patch.object(lane.baseline, "Qmp"), \
                patch.object(lane, "gdm_login", side_effect=login, return_value=False) as gdm_login, \
                patch.object(lane, "observe_updaters", return_value={"error": "no guest"}), \
                patch.object(lane, "read_text", return_value=""), \
                patch.object(lane.subprocess, "run", return_value=SimpleNamespace(stdout="QEMU test\n")), \
                patch("sys.stderr", io.StringIO()), self.assertRaises(SystemExit) as stopped:
            lane.main()
        manifest = self.out / "lane/manifest.json"
        return (stopped.exception.code, gdm_login.call_args,
                json.loads(manifest.read_text()) if manifest.exists() else None, boot.call_count)

    def test_published_autotz_boots_once_and_keeps_every_other_refusal(self):
        receipt, metas = self.published()
        for flags in (["--tour"], ["--boots", "2"], ["--soak", "900", "--soak-revision", "a" * 40],
                      ["--fresh-accounts"], ["--strip-edge"], ["--app-integration"]):
            with self.subTest(flags=flags):
                code, _, _, boots = self.main(receipt, metas, "--published", *flags)
                self.assertEqual((code, boots), (2, 0))
        for argv in ([arg for arg in self.BASE if arg != "--require-kvm"] + ["--published", "--strip-image", "x"],
                     self.BASE + ["--published"]):
            with self.subTest(argv=argv), patch.object(sys, "argv", argv), patch.object(lane, "boot") as boot, \
                    patch("sys.stderr", io.StringIO()), self.assertRaises(SystemExit) as stopped:
                lane.main()
            self.assertEqual(stopped.exception.code, 2)
            boot.assert_not_called()
        code, login, manifest, boots = self.main(receipt, metas, "--published")
        self.assertNotEqual(code, 2)
        self.assertEqual(boots, 1)
        self.assertEqual((login.kwargs["tuna_greeter"], login.kwargs["session_slice"]), (None, False))
        self.assertEqual(manifest["acquisition"], "published")
        for gate in ("V-AUTOTZ", "V-NIGHT-LIGHT-GEOCLUE"):
            self.assertIs(manifest["assertions"][gate]["pass"], False)

    def test_the_receipt_must_match_the_acquisition_and_the_image(self):
        receipt, metas = self.published()
        cases = [(receipt, metas, []), (*self.source_built(), ["--published"]),
                 ([], metas, ["--published"]),
                 ({**receipt, "package_sha256": "f" * 64}, metas, ["--published"]),
                 ({**receipt, "member_sha256": {}}, metas, ["--published"])]
        cases += [(receipt, {**metas, key: "f" * 64}, ["--published"]) for key in metas]
        cases += [(receipt, {k: v for k, v in metas.items() if k != key}, ["--published"]) for key in metas]
        for value, given, flags in cases:
            with self.subTest(receipt=value, metas=given, flags=flags):
                code, _, _, boots = self.main(value, given, *flags)
                self.assertEqual((code, boots), (2, 0))

    def test_only_the_published_autotz_boot_changes_the_account(self):
        agent = unittest.mock.Mock()
        agent.run.return_value = {"account": "tuna-test", "granted": True, "before": ["tuna-test"],
                                  "after": ["tuna-test", "wheel"], "problem": None}

        def login(*_args, at_greeter=None, **_kwargs):
            if at_greeter is not None:
                at_greeter(agent)
            return False

        _, call, _, _ = self.main(*self.source_built(), login=login)
        self.assertNotIn("at_greeter", call.kwargs)
        agent.run.assert_not_called()
        evidence = self.out / "lane/published-administrator.json"
        self.assertFalse(evidence.exists())
        self.main(*self.published(), "--published", login=login)
        agent.run.assert_called_once_with("autotz-administrator-grant")
        recorded = json.loads(evidence.read_text())
        self.assertIn("tuna-vm-lane", recorded["changed_by"])
        self.assertEqual(recorded["grant"]["after"], ["tuna-test", "wheel"])

    def test_the_account_changes_at_the_greeter_before_any_login_key(self):
        events = []
        qmp = unittest.mock.Mock()
        qmp.keys.side_effect = lambda *keys: events.append("keys")
        agent = unittest.mock.Mock()
        with patch.object(lane.guest_agent, "GuestAgent", return_value=agent), \
                patch.object(lane, "greeter_ready", return_value=True), \
                patch.object(lane, "read_ppm"), patch.object(lane, "greeter_colors", return_value=9), \
                patch.object(lane, "difference", return_value=0), \
                patch.object(lane, "greeter_list_ok", return_value=(True, "")), \
                patch.object(lane, "fallback_session_ok", return_value=(True, "")), \
                patch.object(lane, "await_login", return_value=(True, {})), \
                patch.object(lane.time, "sleep"), patch.object(lane.json, "dump"):
            self.assertTrue(lane.gdm_login(qmp, "qga", str(self.out), lambda *_: None,
                                           at_greeter=lambda given: events.append(given)))
        self.assertIs(events[0], agent)
        self.assertEqual(set(events[1:]), {"keys"})

    def consume(self, administrator, session=None, consumer=None):
        results = {}
        agent = unittest.mock.Mock()
        agent.run.side_effect = [session] if session is not None else AssertionError("no guest call expected")

        def native(*_args, night_light, **_kwargs):
            night_light.update(qualified=True, detail="fix followed")
            return {"qualified": True}
        with patch.object(lane.guest_agent, "GuestAgent", return_value=agent), \
                patch("core_apps_autotz.run_native", side_effect=consumer or native) as run_native, \
                patch("sys.stderr", io.StringIO()):
            lane.run_autotz(None, "qga", str(self.out), {}, True,
                            lambda name, ok, detail: results.__setitem__(name, (ok, detail)), administrator)
        return results, run_native.call_count

    def test_an_unproved_administrator_fails_the_gate_without_running_it(self):
        granted = {"grant": {"granted": True, "problem": None}, "error": None}
        member = {"member": True, "wheel_gid": 998, "processes": [{"executable": "tuna-shell-gtk"}]}
        for administrator, session in (({"grant": None, "error": "RuntimeError: refused"}, None),
                                       ({}, None),
                                       (dict(granted), {**member, "member": False})):
            with self.subTest(administrator=administrator):
                results, ran = self.consume(administrator, session)
                self.assertEqual(ran, 0)
                self.assertIs(results["V-AUTOTZ"][0], False)
                self.assertIs(results["V-NIGHT-LIGHT-GEOCLUE"][0], False)
        administrator = dict(granted)
        results, ran = self.consume(administrator, member)
        self.assertEqual((ran, results["V-AUTOTZ"][0], results["V-NIGHT-LIGHT-GEOCLUE"][0]), (1, True, True))
        self.assertIn("wheel", results["V-AUTOTZ"][1])
        self.assertEqual(json.loads((self.out / "published-administrator.json").read_text())["session"], member)

    def test_the_source_built_consumer_asks_for_no_role(self):
        results, ran = self.consume(None)
        self.assertEqual(ran, 1)
        self.assertEqual(results["V-AUTOTZ"],
                         (True, "required independent native automatic-timezone consumer completed"))
        self.assertFalse((self.out / "published-administrator.json").exists())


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

    def test_app_integration_takes_either_image_but_stays_its_own_single_boot(self):
        """#404: --published joins --app-integration; nothing else does."""
        import sys
        base = ["tuna-vm-lane", "--disk", "original.raw", "--app-integration"]
        for acquired in ([], ["--published"]):
            for flags in (["--tour"], ["--boots", "2"], ["--strip-image", "receipt.json"],
                          ["--soak", "900", "--soak-revision", "a" * 40]):
                with self.subTest(argv=acquired + flags), patch.object(sys, "argv", base + acquired + flags), \
                        patch.object(lane, "boot") as boot, \
                        patch("sys.stderr", io.StringIO()) as stderr, self.assertRaises(SystemExit) as error:
                    lane.main()
                self.assertEqual(error.exception.code, 2)
                self.assertIn("--app-integration is its own single pristine boot", stderr.getvalue())
                boot.assert_not_called()

    def test_a_published_app_integration_boot_reports_every_gate_as_published(self):
        """The two-head boot reaches GDM through the published login path, and a
        session that never came up fails every gate instead of omitting it."""
        import sys

        def display_bus(command, **_kwargs):
            address = next(arg for arg in command if arg.startswith("--address="))
            Path(address.removeprefix("--address=unix:path=")).touch()
            return unittest.mock.Mock()

        for extra, published in ((["--published"], True), ([], False)):
            with self.subTest(published=published), tempfile.TemporaryDirectory() as out, \
                    patch.object(sys, "argv", ["tuna-vm-lane", "--disk", "original.raw", "--out", out,
                                               "--app-integration", *extra]), \
                    patch.object(lane, "boot", return_value=(unittest.mock.Mock(), "qmp", "serial", True, "qga")) as boot, \
                    patch.object(lane.baseline, "Qmp"), \
                    patch.object(lane, "gdm_login", return_value=False) as login, \
                    patch.object(lane, "observe_updaters", return_value={"error": "no guest"}), \
                    patch.object(lane, "read_text", return_value=""), \
                    patch.object(lane.subprocess, "Popen", side_effect=display_bus), \
                    patch.object(lane.subprocess, "run", return_value=SimpleNamespace(stdout="QEMU test\n")), \
                    patch("sys.stderr", io.StringIO()):
                with self.assertRaises(SystemExit) as stopped:
                    lane.main()
                self.assertNotEqual(stopped.exception.code, 2)
                boot.assert_called_once()
                self.assertTrue(boot.call_args.kwargs["display_bus"].startswith("unix:path="))
                self.assertEqual(login.call_args.kwargs, {"tuna_greeter": None if published else True, "session_slice": not published})
                manifest = json.loads((Path(out) / "manifest.json").read_text())
                self.assertEqual(manifest["acquisition"], "published" if published else "source-built")
                assertions = manifest["assertions"]
                for gate in lane.app_integration.GATES:
                    self.assertIs(assertions[gate]["pass"], False)
                self.assertEqual("V-STRICT-PUBLISHED" in assertions, published)
                self.assertEqual("V-WAYLAND-0" in assertions, not published)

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

    # The shape of marlin-vm run 51517974621's final boot.
    STOPPED = {"V-A11Y-CLIENT": (False, "the lifecycle never reached the installed desktop gates"),
               "V-CURSOR": (False, "the lifecycle never reached the installed desktop gates"),
               "V-PANEL": (True, "drawn"),
               "V-PANEL-LAYOUT": (False, "the tour never reached the installed panel layout gate"),
               "V-NOTIFY": (False, "not reached: GateError: no fixture"),
               "V-STRIP-INSTALLED": (False, "actual installed strip input failed"),
               "V-LIFECYCLE": (False, "tour/lifecycle failed: installed strip endpoint did not become ready")}

    def test_annotations_start_with_the_root_causes_and_fold_the_unreached_gates(self):
        lines = lane.failure_annotations(self.STOPPED)
        self.assertEqual(lines[:2], [
            "::error title=V-LIFECYCLE::tour/lifecycle failed: installed strip endpoint did not become ready",
            "::error title=V-STRIP-INSTALLED::actual installed strip input failed"])
        self.assertEqual(lines[2:], [
            "::error title=Assertions not reached::4 not reached: V-A11Y-CLIENT, V-CURSOR, V-NOTIFY, V-PANEL-LAYOUT. "
            "Reasons: not reached: GateError: no fixture; the lifecycle never reached the installed desktop gates; "
            "the tour never reached the installed panel layout gate"])

    def test_the_unreached_summary_is_one_bounded_line(self):
        results = {f"V-GATE-{index:04d}": (False, f"not reached: error {index}\n" + "x " * 900) for index in range(900)}
        line, = lane.failure_annotations(results)
        self.assertNotRegex(line, r"[\r\n]")
        self.assertLess(len(line), 4200)

    def test_the_report_keeps_every_failure_and_ends_with_the_root_causes(self):
        report = lane.failure_report(self.STOPPED)
        self.assertEqual([line.split()[1] for line in report],
                         ["V-A11Y-CLIENT", "V-CURSOR", "V-NOTIFY", "V-PANEL-LAYOUT", "V-LIFECYCLE", "V-STRIP-INSTALLED"])

    def test_a_gate_that_ran_and_missed_its_own_target_is_a_root_cause(self):
        for detail in ("Tab never reached the accessibility menu",
                       "logind suspend never reached QEMU SUSPENDED; no pause substitute",
                       "session never came up, no screendump checked"):
            with self.subTest(detail=detail):
                self.assertEqual(lane.failure_annotations({"V-X": (False, detail)}), [f"::error title=V-X::{detail}"])


class FailureOrder(unittest.TestCase):
    """What stopped the lane is read before the stages it kept from running."""

    def stopped(self):
        """marlin-vm run 51526831390's shape: the strip gate stopped the lifecycle."""
        return {"V-STRIP-INSTALLED": (False, "receipt retained"),
                "V-STRIP-COLUMN-CHORDS": (False, "failed before the chords completed"),
                "V-LIFECYCLE": (False, "tour/lifecycle failed: no strip endpoint"),
                "V-PANEL": (True, "drawn"),
                "V-CURSOR": (False, lane.NotReached("the lifecycle never reached the installed desktop gates")),
                "J-SEARCH-COMPOSE-CAPS": (False, lane.NotReached("the lifecycle never reached the search gates"))}

    def test_annotations_start_with_the_cause_and_keep_every_failure(self):
        titles = [line.split("title=")[1].split("::")[0] for line in lane.failure_annotations(self.stopped())]
        self.assertEqual(titles, ["V-LIFECYCLE", "V-STRIP-COLUMN-CHORDS", "V-STRIP-INSTALLED",
                                  "Assertions not reached"])
        self.assertIn("2 not reached: J-SEARCH-COMPOSE-CAPS, V-CURSOR.", lane.failure_annotations(self.stopped())[-1])

    def test_the_text_report_ends_with_the_causes_and_keeps_every_failure(self):
        ids = [line.split()[1] for line in lane.failure_report(self.stopped())]
        self.assertEqual(ids, ["J-SEARCH-COMPOSE-CAPS", "V-CURSOR",
                               "V-LIFECYCLE", "V-STRIP-COLUMN-CHORDS", "V-STRIP-INSTALLED"])

    def test_a_marked_fallback_is_unreached_whatever_its_wording(self):
        results = {"V-B": (False, "the pointer never reached the window"),
                   "V-A": (False, lane.NotReached("the session's socket was never read"))}
        causes, unreached = lane.failed_reasons(results)
        self.assertEqual([name for name, _ in causes], ["V-B"])
        self.assertEqual([name for name, _ in unreached], ["V-A"])

    def test_the_mark_leaves_the_recorded_text_unchanged(self):
        text = "the lifecycle never reached its Log Out"
        self.assertEqual(f"{lane.NotReached(text)}", text)
        self.assertEqual(json.dumps({"detail": lane.NotReached(text)}), json.dumps({"detail": text}))

    def test_every_fallback_of_a_stage_that_never_ran_is_marked(self):
        main = next(node for node in ast.parse(Path(lane.__file__).read_text()).body
                    if isinstance(node, ast.FunctionDef) and node.name == "main")
        details = [node.args[1].elts[1] for node in ast.walk(main)
                   if isinstance(node, ast.Call) and ast.unparse(node.func) == "results.setdefault"]
        self.assertGreater(len(details), 20)
        unmarked = [ast.unparse(detail) for detail in details
                    if not (isinstance(detail, ast.Call) and ast.unparse(detail.func) == "NotReached")]
        # This one carries the exception that stopped the stage: a cause.
        self.assertEqual(unmarked, ["f'app-integration failed: {error}'"])


class ReportOnlyVerdicts(unittest.TestCase):
    """The lane's last lines: report-only verdicts beside, never in, its result."""

    def setUp(self):
        import vm_shell_gates
        self.gates = ("V-FAKE-A", "V-FAKE-B")
        patcher = patch.object(vm_shell_gates, "REPORT_ONLY_GATES", self.gates)
        patcher.start()
        self.addCleanup(patcher.stop)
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
                         ["::notice title=Report-only gates::" + "%0A".join(lines)])

    def test_a_failed_verdict_is_an_error_that_leaves_the_status_alone(self):
        self.verdicts.update({gate: (True, "heard") for gate in self.gates})
        self.verdicts["V-FAKE-B"] = (False, "50% off\r\n::error::x" + " y" * 2000)
        status, out, _ = self.finish({"V-PANEL": (True, "drawn")})
        self.assertIsNone(status, "a report-only FAIL never fails the lane")
        annotation, = (line for line in out if line.startswith("::"))
        self.assertTrue(annotation.startswith("::error title=Report-only gates::"))
        self.assertIn("V-FAKE-B (report-only): FAIL 50%25 off ::error::x y", annotation)
        self.assertLess(len(annotation), 4000)

    def test_gates_that_never_ran_are_not_reached_on_a_failed_lane_too(self):
        status, out, err = self.finish({"V-PANEL": (False, "blank")})
        self.assertIn("FAILED V-PANEL", status)
        self.assertIn("V-PANEL FAIL: blank", err)
        self.assertEqual([line for line in out if not line.startswith("::")],
                         [f"{gate} (report-only): FAIL not reached" for gate in self.gates])
        self.assertTrue(out[-1].startswith("::error title=Report-only gates::"))

    def test_no_report_only_gate_prints_and_annotates_nothing(self):
        import vm_shell_gates
        with patch.object(vm_shell_gates, "REPORT_ONLY_GATES", ()):
            status, out, _ = self.finish({"V-PANEL": (True, "drawn")})
        self.assertIsNone(status)
        self.assertNotIn("", out)
        self.assertFalse([line for line in out if line.startswith("::") or "report-only" in line.lower()])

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

    def final_line(self, manifests, codes):
        """The one line repeat_boots prints before its unchanged exit."""
        with tempfile.TemporaryDirectory() as root, patch("sys.stderr", io.StringIO()) as err:
            with self.assertRaises(SystemExit) as stop:
                self.run_boots(root, manifests, codes)
        self.assertEqual(stop.exception.code, "tuna-vm-lane: repeated boot gate failed")
        line, = err.getvalue().splitlines()
        return line

    def test_the_last_line_names_the_failed_boot_and_its_root_causes(self):
        startup = {"V-DRM": {"pass": True, "detail": "lit"}}
        stopped = {**startup,
                   "V-CURSOR": {"pass": False, "detail": "the lifecycle never reached the installed desktop gates"},
                   "V-ACTUAL": {"pass": False, "detail": "strip\nfailed"},
                   "V-LIFECYCLE": {"pass": False, "detail": "tour/lifecycle failed: no endpoint"}}
        self.assertEqual(
            self.final_line([startup] * 4 + [stopped], [0, 0, 0, 0, 1]),
            "tuna-vm-lane: boots that returned nonzero: 5 (exit 1); boot 5: "
            "V-LIFECYCLE: tour/lifecycle failed: no endpoint; V-ACTUAL: strip failed")

    def test_the_last_line_covers_boots_without_a_root_cause(self):
        startup = {"V-DRM": {"pass": True, "detail": "lit"}}
        unreached = {**startup, "V-NOTIFY": {"pass": False, "detail": "not reached: GateError: no fixture"}}
        for last, codes, line in (
                (unreached, [0, 0, 0, 0, 1], "5 (exit 1); boot 5: V-NOTIFY: not reached: GateError: no fixture"),
                (startup, [0, -9, 0, 0, 0], "2 (exit -9); boot 2: no failed assertion"),
                ({}, [0] * 5, "none; boot 5: V-DRM: missing from its manifest")):
            with self.subTest(line=line):
                self.assertEqual(self.final_line([startup] * 4 + [last], codes),
                                 "tuna-vm-lane: boots that returned nonzero: " + line)

    def test_the_last_line_is_bounded_and_keeps_every_failing_boot(self):
        broken = {f"V-GATE-{index:03d}": {"pass": False, "detail": "x " * 3000} for index in range(200)}
        line = self.final_line([broken] * 5, [1] * 5)
        self.assertLess(len(line), 4200)
        self.assertIn("nonzero: 1 (exit 1), 2 (exit 1), 3 (exit 1), 4 (exit 1), 5 (exit 1);", line)
        for boot in range(1, 6):
            self.assertIn(f"boot {boot}: V-GATE-000: x x", line)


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


class WaylandInfoGate(unittest.TestCase):
    """V-WAYLAND-INFO (#588): the installed login session's globals against the
    native Marlin GNOME 51 list. The good capture is GNOME's own from that
    session, used as wayland-info text to parse; it is no Tuna Desktop capture."""

    GNOME = (Path(__file__).resolve().parents[2]
             / "tests/protocols/marlin-gnome-wayland-info.txt").read_text(encoding="utf-8")

    def gate(self, reply):
        """Record the gate for one guest reply; (ok, detail, artifact names)."""
        records, calls = [], []

        def run(action, *_, **__):
            calls.append(action)
            if isinstance(reply, Exception):
                raise reply
            return reply
        with tempfile.TemporaryDirectory() as out:
            lane.record_wayland_info(SimpleNamespace(run=run), out, lambda *row: records.append(row))
            self.files = {path.name: path.read_text() for path in Path(out).iterdir()}
        self.assertEqual(calls, ["wayland-info"])
        self.assertEqual([row[0] for row in records], ["V-WAYLAND-INFO"])
        self.assertNotIn("\n", records[0][2])
        return records[0][1:]

    def reply(self, text=None, **changes):
        return {"socket": "wayland-0", "exit": 0, "truncated": False, "interfaces_only": False,
                "text": self.GNOME if text is None else text, **changes}

    def without(self, interface):
        text = re.sub(rf"(?m)^interface: '{interface}'.*\n", "", self.GNOME)
        self.assertNotEqual(text, self.GNOME)
        return text

    def test_a_capture_at_gnomes_versions_passes_and_is_kept(self):
        ok, detail = self.gate(self.reply())
        self.assertTrue(ok, detail)
        self.assertEqual(self.files["wayland-info.txt"], self.GNOME)
        self.assertRegex(self.files["wayland-info-marlin-compare.txt"], r"wp_drm_lease_device_v1 .* ok\n")

    def test_interface_lines_alone_are_enough(self):
        text = "".join(line for line in self.GNOME.splitlines(True) if line.startswith("interface:"))
        ok, detail = self.gate(self.reply(text, interfaces_only=True))
        self.assertTrue(ok, detail)

    def test_a_missing_global_fails(self):
        ok, detail = self.gate(self.reply(self.without("xdg_activation_v1")))
        self.assertFalse(ok)
        self.assertIn("xdg_activation_v1: missing", detail)

    def test_an_older_global_fails(self):
        text = re.sub(r"('xdg_wm_base',\s+version:\s+)7", r"\g<1>6", self.GNOME)
        ok, detail = self.gate(self.reply(text))
        self.assertFalse(ok)
        self.assertIn("xdg_wm_base: v6, need v7", detail)

    def test_the_native_session_must_offer_drm_lease(self):
        ok, detail = self.gate(self.reply(self.without("wp_drm_lease_device_v1")))
        self.assertFalse(ok)
        self.assertIn("wp_drm_lease_device_v1: missing", detail)

    def test_a_probe_without_a_complete_capture_fails(self):
        for reply in (RuntimeError("guest lifecycle wayland-info failed (exit=1)"),
                      TimeoutError("absolute guest-agent deadline"),
                      self.reply(exit=1), self.reply(exit=137), self.reply(exit=-1, text=""),
                      self.reply(text=""), self.reply(text="no globals here\n"),
                      self.reply(truncated=True), {}, None):
            with self.subTest(reply=str(reply)[:60]):
                self.assertFalse(self.gate(reply)[0])

    def test_a_session_that_never_came_up_cannot_omit_the_gate(self):
        for extra, expected in (([], False), (["--published"], None)):
            with self.subTest(extra=extra), tempfile.TemporaryDirectory() as out, \
                    patch.object(sys, "argv", ["tuna-vm-lane", "--disk", "original.raw", "--out", out, *extra]), \
                    patch.object(lane, "boot", return_value=(unittest.mock.Mock(), "qmp", "serial", True, "qga")), \
                    patch.object(lane.baseline, "Qmp"), \
                    patch.object(lane, "gdm_login", return_value=False), \
                    patch.object(lane, "read_text", return_value=""), \
                    patch.object(lane.subprocess, "run", return_value=SimpleNamespace(stdout="QEMU test\n")), \
                    patch("sys.stderr", io.StringIO()):
                with self.assertRaises(SystemExit):
                    lane.main()
                assertions = json.loads((Path(out) / "manifest.json").read_text())["assertions"]
                self.assertEqual(assertions.get("V-WAYLAND-INFO", {}).get("pass"), expected)


class GuestWaylandInfo(unittest.TestCase):
    """The guest's half: the real wayland-info, as the owner, on the login
    compositor's own socket, bounded, with an incomplete capture marked."""

    LINE = "interface: 'wl_shm', version:  2, name:  2\n"

    def probe(self, stdout=None, returncode=0, error=None):
        source = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        nodes = [node for node in ast.parse(source.read_text()).body
                 if (isinstance(node, ast.FunctionDef) and node.name == "wayland_info")
                 or (isinstance(node, ast.Assign) and node.targets[0].id == "WAYLAND_INFO_LIMIT")]
        self.commands = []

        def run(command, **options):
            self.commands.append(command)
            self.assertGreater(options["timeout"], 0)
            if error:
                raise error
            return SimpleNamespace(returncode=returncode, stdout=stdout)
        scope = {"subprocess": SimpleNamespace(run=run, PIPE=-1, DEVNULL=-3,
                                               TimeoutExpired=subprocess.TimeoutExpired),
                 "OWNER": SimpleNamespace(pw_name="tuna-test"), "RUNTIME": "/run/user/1000",
                 "COMPOSITOR": "tuna-compositor", "session_display": {7: "wayland-0"}.__getitem__,
                 "inventory": lambda: {"processes": [{"pid": 5, "executable": "tuna-shell-gtk"},
                                                     {"pid": 7, "executable": "tuna-compositor"}]}}
        exec(compile(ast.Module(body=nodes, type_ignores=[]), str(source), "exec"), scope)
        self.limit = scope["WAYLAND_INFO_LIMIT"]
        return scope["wayland_info"]()

    def test_it_runs_as_the_owner_on_the_compositors_socket(self):
        text = self.LINE + "\tformats (fourcc):\n"
        self.assertEqual(self.probe(text.encode()), {"socket": "wayland-0", "exit": 0, "truncated": False,
                                                     "interfaces_only": False, "text": text})
        command, = self.commands
        self.assertEqual(command[:3], ["runuser", "-u", "tuna-test"])
        self.assertIn("XDG_RUNTIME_DIR=/run/user/1000", command)
        self.assertIn("WAYLAND_DISPLAY=wayland-0", command)
        self.assertEqual(command[-1], "wayland-info")

    def test_a_large_capture_keeps_only_its_interface_lines(self):
        self.probe(b"")
        result = self.probe(self.LINE.encode() + b"\tmode\n" * self.limit)
        self.assertEqual((result["text"], result["interfaces_only"], result["truncated"]),
                         (self.LINE, True, False))
        result = self.probe(self.LINE.encode() * self.limit)
        self.assertTrue(result["truncated"])
        self.assertLessEqual(len(result["text"]), self.limit)

    def test_incomplete_captures_are_marked(self):
        self.assertTrue(self.probe(b"")["truncated"])
        self.assertTrue(self.probe(self.LINE.encode()[:-1])["truncated"])
        self.assertEqual(self.probe(self.LINE.encode(), returncode=137)["exit"], 137)
        timed_out = self.probe(error=subprocess.TimeoutExpired("wayland-info", 7))
        self.assertEqual((timed_out["exit"], timed_out["truncated"]), (-1, True))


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

    def test_hw_cursor_failure_record_is_accepted_and_logged(self):
        record = {"operation": "hw-cursor", "exception_type": "TimeoutExpired", "frames": [["hw_cursor", 134]]}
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


class WelcomeDialogGate(unittest.TestCase):
    """#3584: V-WELCOME-DIALOG's keys against a fake session; the marlin-vm
    lane proves them on the installed image."""

    class Session:
        """Two buttons; `deaf` drops every key, as a dialog without the
        keyboard would."""
        def __init__(self, deaf=False, up=True, leaves_overview=False):
            self.deaf, self.up, self.leaves_overview = deaf, up, leaves_overview
            self.focus, self.overview, self.sent = "Take Tour", True, []

        def keys(self, name):
            self.sent.append(name)
            if self.deaf or not self.up:
                return
            if name in ("tab", "up", "down"):
                self.focus = "Skip" if self.focus == "Take Tour" else "Take Tour"
            elif name in ("ret", "esc"):
                self.up = False
                self.overview = not self.leaves_overview

        def run(self, action, *arguments, **_):
            assert (action, arguments) == ("gates-a11y", ("Welcome",))
            nodes = [{"name": name, "focused": name == self.focus} for name in ("Take Tour", "Skip")]
            layers = [{"namespace": "tuna-welcome"}] if self.up else []
            return {"nodes": nodes if self.up else [],
                    "scene": {"overview_open": self.overview, "layers": layers}}

        def close(self):
            pass

    def gate(self, session, dismiss="ret"):
        results = []
        with patch.object(lane.guest_agent, "GuestAgent", return_value=session), \
                patch.object(lane, "WELCOME_SECONDS", 0):
            lane.welcome_dialog_gate(session, "qga", lambda *row: results.append(row), dismiss)
        self.assertEqual([row[0] for row in results], ["V-WELCOME-DIALOG"])
        return results[0][1:]

    def test_tab_and_arrows_move_the_focus_and_the_last_key_closes_it(self):
        for dismiss in ("ret", "esc"):
            with self.subTest(dismiss=dismiss):
                session = self.Session()
                ok, detail = self.gate(session, dismiss)
                self.assertTrue(ok, detail)
                self.assertEqual(session.sent, ["tab", "up", "down", dismiss])

    def test_a_dialog_without_the_keyboard_fails_before_enter(self):
        session = self.Session(deaf=True)
        ok, detail = self.gate(session)
        self.assertFalse(ok)
        self.assertIn("tab did not move the focus to Skip", detail)
        self.assertEqual(session.sent, ["tab"])

    def test_no_dialog_or_a_closed_overview_fails(self):
        ok, detail = self.gate(self.Session(up=False))
        self.assertFalse(ok)
        self.assertIn("Take Tour focused", detail)
        ok, detail = self.gate(self.Session(leaves_overview=True))
        self.assertFalse(ok)
        self.assertIn("ret did not close the dialog over the overview", detail)


# The rest of this suite, by subject. Running this file runs every test, and
# `vm-boot-tests.py <Class>` still finds each class by name.
for part in ("orca", "lifecycle", "end-session"):
    part_path = Path(__file__).resolve().parent / f"vm-boot-{part}-tests.py"
    part_loader = importlib.machinery.SourceFileLoader(f"vm_boot_{part.replace('-', '_')}_tests", str(part_path))
    part_module = importlib.util.module_from_spec(importlib.util.spec_from_loader(part_loader.name, part_loader))
    part_loader.exec_module(part_module)
    # A comprehension keeps its names local: a class left in a module-level
    # loop variable would be collected, and run, a second time.
    part_cases = {name: value for name, value in vars(part_module).items()
                  if isinstance(value, type) and issubclass(value, unittest.TestCase)}
    if part_cases.keys() & globals().keys():
        raise RuntimeError(f"{part_path.name} redefines {sorted(part_cases.keys() & globals().keys())}, hiding tests")
    globals().update(part_cases)


if __name__ == "__main__":
    unittest.main()
