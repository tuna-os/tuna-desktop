#!/usr/bin/env python3
"""Tests for the QEMU backend of the installed session-restore journey (#1632)."""
import contextlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS / "lib"))
import corral_qemu  # noqa: E402
import corral_session_restore_summary as summary  # noqa: E402
from test_corral_session_restore import load_journey  # noqa: E402

IMAGE = "ghcr.io/tuna-os/marlin@sha256:" + "a" * 64
NAME = "tuna-q-variant-test"
SECRET = "-----BEGIN OPENSSH PRIVATE KEY-----"
PROCESS = {"pid": 42, "startTicks": 7, "state": "S", "executable": "/usr/bin/qemu-system-x86_64"}


class Host:
    """The commands a run issues, answered as the pinned Corral v0.9.0 does."""

    def __init__(self, home):
        self.home, self.calls, self.fail = home, [], None
        self.info = {"name": NAME, "cpu": 4, "memory": "6G", "firmware": "uefi", "ssh_port": 2235,
                     "tailscale_ip": "127.0.0.1"}
        self.qmp = {"query-name": {"name": NAME}, "query-kvm": {"enabled": True}, "quit": {},
                    "query-version": {"qemu": {"major": 10, "minor": 2, "micro": 0}},
                    "query-mice": [{"name": "QEMU HID Tablet", "current": True, "absolute": True}]}
        self.directory = home / ".local/share/corral/vms" / NAME
        self.unit = home / f".config/systemd/user/corral-{NAME}.service"

    def __call__(self, argv, timeout=120, input=None):
        self.calls.append(argv)
        stdout, verb = "", argv[3] if argv[1:3] == ["--backend", "qemu"] else argv[0]
        if verb == self.fail:
            return {"argv": argv, "exit": 1, "stdout": "", "stderr": "refused"}
        if verb == "git":
            stdout = corral_qemu.CORRAL_SOURCE + "\n"
        elif verb == "ssh-keygen":
            key = Path(argv[argv.index("-f") + 1])
            key.write_text(SECRET)
            Path(f"{key}.pub").write_text("ssh-ed25519 AAAA journey\n")
        elif verb == "create":
            (self.directory / "command.json").write_text(json.dumps({"binary": "qemu", "args": ["-vga", "virtio"]}))
            (self.directory / "serial.log").write_text("boot\n")
            self.unit.parent.mkdir(parents=True)
            self.unit.write_text("[Service]\nExecStart=qemu -vga virtio\nRestart=no\n")
        elif verb == "info":
            stdout = json.dumps(self.info)
        elif verb == "qmp":
            stdout = json.dumps(self.qmp[argv[5]])
        elif verb == "delete":
            for path in self.directory.iterdir():
                path.unlink()
            self.directory.rmdir()
        return {"argv": argv, "exit": 0, "stdout": stdout, "stderr": ""}


class BackendTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.out = self.home / "evidence"
        self.out.mkdir()
        self.host = Host(self.home)
        self.process, self.retired = dict(PROCESS), []
        firstboot = corral_qemu.firstboot
        self.builds = []
        for target, name, value in (
                (corral_qemu.Path, "home", lambda: self.home),
                (corral_qemu.os, "access", lambda *a: True),
                (firstboot, "fetch_corral", lambda *a: None),
                (firstboot, "run_builder", self.build),
                (firstboot, "retire_builder", self.retired.append),
                (firstboot, "qmp_process_identity", lambda directory: dict(self.process)),
                (firstboot, "process_identity", lambda pid: None),
                (firstboot, "run", lambda *a, **kw: b"{}")):
            patcher = patch.object(target, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        self.states = []
        self.vm = corral_qemu.QemuVM(self.host, NAME, IMAGE, self.out, self.home / "corral",
                                     lambda state: self.states.append(json.dumps(state)))
        self.addCleanup(lambda: subprocess.run(["rm", "-rf", str(self.vm.work)], check=True))

    def build(self, argv, source, log, stdin=None):
        self.builds.append((argv, stdin))
        self.vm.raw.write_bytes(b"disk")
        log.write_text("built\n")

    def boot(self):
        self.provision = {}
        self.vm.prepare()
        self.vm.install("tuna-test", "tuna", "40Gi", self.provision)
        return self.vm.create(4, "6G", "40Gi")

    def test_commands_keep_the_journeys_profile(self):
        facts = self.boot()
        create = next(c for c in self.host.calls if "create" in c)
        self.assertEqual(create[1:], [
            "--backend", "qemu", "create", NAME, "--force", "--loopback", "--qcow", str(self.vm.raw),
            "--firmware", "uefi", "--disk", "40G", "--mem", "6G", "--cpu", "4"])
        # Both of Corral's launch records get the absolute pointer, before the start.
        self.assertEqual(json.loads((self.host.directory / "command.json").read_text())["args"],
                         ["-vga", "virtio", *corral_qemu.POINTER])
        self.assertIn("ExecStart=qemu -vga virtio -device qemu-xhci -device usb-tablet\nRestart",
                      self.host.unit.read_text())
        self.assertEqual((facts["cpu"], facts["memory"], facts["firmware"], facts["kvm"], facts["qemu"]),
                         (4, "6G", "uefi", True, "10.2.0"))
        self.assertTrue(self.vm.pointer()["absolute"])
        ssh = self.vm.ssh_argv("true")
        self.assertEqual(ssh[-2:], ["root@127.0.0.1", "true"])
        self.assertEqual(ssh[ssh.index("-p") + 1], "2235")
        self.assertEqual(self.vm.wait_argv("--paint")[1:],
                         ["--backend", "qemu", "--json", "wait", "qemu//local/" + NAME, "--paint",
                          "--ssh-identity", str(self.vm.key)])
        argv, stdin = self.builds[0]
        self.assertEqual(argv[3:], [IMAGE, str(self.vm.raw), "40G", f"{self.vm.key}.pub", "tuna-test"])
        self.assertEqual(stdin, b"tuna\n")

    def test_the_receipt_states_the_kernel_arguments_the_helper_installs(self):
        self.boot()
        kargs = re.search(r"Kargs: \[\]string\{([^}]*)\}", corral_qemu.DISK_HELPER.read_text())[1]
        installed = re.findall(r'"([^"]*)"', kargs)
        self.assertEqual(self.provision["kernel_arguments"], installed)
        # Published Marlin images ship sshd off; `corral wait` needs it.
        self.assertIn("systemd.wants=sshd.service", installed)

    def test_wrong_profile_or_missing_kvm_is_refused(self):
        self.host.info["memory"] = "4G"
        with self.assertRaisesRegex(ValueError, "profile"):
            self.boot()

    def test_a_guest_without_kvm_is_refused(self):
        self.host.qmp["query-kvm"] = {"enabled": False}
        with self.assertRaisesRegex(ValueError, "KVM"):
            self.boot()

    def test_a_host_without_kvm_is_refused_before_anything_is_made(self):
        with patch.object(corral_qemu.os, "access", lambda *a: False), self.assertRaisesRegex(ValueError, "KVM"):
            self.vm.prepare()
        self.assertEqual(self.host.calls, [])
        self.assertTrue(self.vm.cleanup()["deleted"])

    def test_a_directory_this_run_did_not_make_is_never_touched(self):
        self.host.directory.mkdir(parents=True)
        (self.host.directory / "disk.qcow2").write_text("someone else's")
        with self.assertRaises(FileExistsError):
            self.vm.prepare()
        self.assertTrue(self.vm.cleanup()["deleted"])
        self.assertTrue((self.host.directory / "disk.qcow2").exists())

    def test_identity_mismatch_refuses_the_vm(self):
        self.boot()
        for change in (lambda: self.process.update(pid=43),
                       lambda: self.host.qmp.update({"query-name": {"name": "other"}}),
                       lambda: self.host.info.update(ssh_port=2300),
                       lambda: self.host.info.update(tailscale_ip="100.64.0.1")):
            process, qmp, info = dict(self.process), dict(self.host.qmp), dict(self.host.info)
            with self.subTest(change=change):
                change()
                with self.assertRaises(ValueError):
                    self.vm.acquire("test")
                for use in (lambda: self.vm.target, lambda: self.vm.ssh_argv("true")):
                    with self.assertRaisesRegex(ValueError, "no validated"):
                        use()
            self.process, self.host.qmp, self.host.info = process, qmp, info
        self.vm.acquire("test")

    def test_a_console_of_another_vm_is_refused_and_stopped(self):
        self.boot()
        for endpoint in ({"vm": "other", "namespace": "local", "url": "http://127.0.0.1:1/"},
                         {"vm": NAME, "namespace": "local", "url": "http://0.0.0.0:1/"}):
            with patch.object(corral_qemu.subprocess, "Popen") as popen, \
                    patch.object(corral_qemu.firstboot, "event", return_value=endpoint), \
                    patch.object(corral_qemu.firstboot, "stop_console") as stop:
                with self.assertRaisesRegex(ValueError, "endpoint identity"):
                    self.vm.start_console()
                stop.assert_called_once_with(popen.return_value)

    def test_cleanup_keeps_the_logs_and_drops_the_key(self):
        self.boot()
        report = self.vm.cleanup()
        self.assertEqual((report["deleted"], report["failures"]), (True, []))
        self.assertEqual((self.out / "serial.log").read_text(), "boot\n")
        self.assertFalse(self.vm.work.exists() or self.host.directory.exists())
        self.assertEqual(self.retired, [self.vm.raw])

    def test_cleanup_after_a_failed_create_removes_only_what_was_reserved(self):
        self.host.fail = "create"
        with self.assertRaisesRegex(RuntimeError, "refused"):
            self.boot()
        self.assertTrue(self.vm.cleanup()["deleted"])
        self.assertFalse(self.host.directory.exists())
        self.assertFalse(any("delete" in call for call in self.host.calls))

    def test_cleanup_of_a_vm_that_is_not_ours_fails_closed(self):
        self.boot()
        self.host.qmp["query-name"] = {"name": "other"}
        report = self.vm.cleanup()
        self.assertFalse(report["deleted"])
        self.assertIn("different VM", report["failures"][0])
        self.assertFalse(any("quit" in call or "delete" in call for call in self.host.calls))
        self.assertTrue(self.host.directory.exists())
        self.assertFalse(self.vm.key.exists())

    def test_no_private_key_in_the_receipt_or_the_evidence(self):
        self.boot()
        self.assertEqual(self.vm.key.read_text(), SECRET)
        self.vm.cleanup()
        evidence = json.dumps(self.provision) + "".join(self.states) + "".join(
            path.read_text() for path in self.out.iterdir())
        self.assertNotIn("PRIVATE KEY", evidence)
        self.assertNotIn(self.vm.work, self.out.parents)
        key = self.provision["root_ssh_key"]
        self.assertEqual((key["public_key"], key["private_key_recorded"]), ("ssh-ed25519 AAAA journey", False))
        self.assertEqual(self.provision["account"]["user"], "tuna-test")


class CommandLineTests(unittest.TestCase):
    QEMU = ["--backend", "qemu", "--session-restore", "--corral-source", "/corral"]

    def refusal(self, *argv, image=IMAGE):
        journey, stderr = load_journey(), io.StringIO()
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stderr(stderr), \
                patch.object(sys, "argv", ["journey", "--image", image, "--out", tmp + "/out", *argv]):
            with self.assertRaises(SystemExit) as exited:
                journey.main()
            self.assertEqual(exited.exception.code, 2)
            self.assertFalse(Path(tmp, "out").exists())
        return stderr.getvalue()

    def test_arguments_must_fit_the_backend(self):
        for argv, message in (
                ([], "requires --node"),
                (["--node", "n", "--corral-source", "/c"], "--backend qemu only"),
                ([*self.QEMU, "--node", "n"], "names a KubeVirt node"),
                (["--backend", "qemu", "--corral-source", "/c"], "only the --session-restore journey"),
                (["--backend", "qemu", "--corral-source", "/c", "--qualification-only"], "only the --session-restore"),
                (["--backend", "qemu", "--session-restore"], "requires --corral-source"),
                ([*self.QEMU, "--keep"], "always deletes"),
                ([*self.QEMU, "--reuse"], "fresh install"),
                ([*self.QEMU, "--mem", "lots"], "--mem like")):
            with self.subTest(argv=argv):
                self.assertIn(message, self.refusal(*argv))
        self.assertIn("marlin@sha256", self.refusal(*self.QEMU, image="ghcr.io/x/y@sha256:" + "a" * 64))

    def run_main(self, journey, vm, size=(1280, 800)):
        """main() with a fake VM and page; returns (exit or error, manifest)."""
        class FakeConsole:
            def __init__(self, *args): pass
            def open(self): pass
            def size(self): return list(size)
            def close(self): pass

        class Steps:
            def __init__(self, args, guest, console, receipt, out): self.receipt = receipt
            def run(self): self.receipt["steps"].append({"id": "sr", "result": "pass", "checks": []})
        playwright = SimpleNamespace(sync_playwright=lambda: contextlib.nullcontext())
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()), \
                patch.dict(sys.modules, {"playwright": SimpleNamespace(), "playwright.sync_api": playwright}), \
                patch.object(corral_qemu, "QemuVM", lambda *args: vm), \
                patch.object(journey, "Console", FakeConsole), \
                patch.object(journey, "SessionRestoreJourney", Steps), \
                patch.object(journey, "record_guest"), \
                patch.object(sys, "argv", ["journey", "--image", IMAGE, "--out", tmp + "/out", *self.QEMU]):
            try:
                outcome = journey.main()
            except Exception as error:
                outcome = error
            return outcome, json.loads(Path(tmp, "out/manifest.json").read_text())

    def fake_vm(self, deleted=True):
        return SimpleNamespace(
            state={"backend": "qemu"}, target="qemu//local/x", cleanup=lambda: {"deleted": deleted},
            prepare=lambda: {"source": corral_qemu.CORRAL_SOURCE, "sha256": corral_qemu.CORRAL_SHA256},
            install=lambda *a: None, create=lambda *a: {"kvm": True}, pointer=lambda: {"absolute": True},
            acquire=lambda boundary: None, argv=lambda *a: ["corral", *a], wait_argv=lambda *a: ["corral", "wait", *a],
            start_console=lambda: (SimpleNamespace(terminate=lambda: None, wait=lambda timeout: 0),
                                   {"url": "http://127.0.0.1:1/"}))

    def ready(self, journey, ready):
        return patch.object(journey, "run", return_value=SimpleNamespace(
            returncode=0 if ready else 1, stdout=json.dumps({"ready": ready}), stderr=""))

    def test_manifest_names_the_backend_and_cleanup_decides_the_exit(self):
        for deleted, code in ((True, 0), (False, 1)):
            journey = load_journey()
            with self.subTest(deleted=deleted), self.ready(journey, True):
                outcome, manifest = self.run_main(journey, self.fake_vm(deleted))
                self.assertEqual(outcome, code)
                self.assertEqual(manifest["vm"]["backend"], "qemu")
                self.assertEqual(manifest["image"]["ref"], IMAGE)
                self.assertEqual(manifest["corral"]["source"], corral_qemu.CORRAL_SOURCE)

    def test_readiness_timeout_stops_the_run_and_still_cleans_up(self):
        def refuse(argv):
            raise subprocess.TimeoutExpired(argv, 90)

        def paint(argv):
            Path(argv[-1]).write_bytes(b"frame")
            return SimpleNamespace(returncode=0, stdout="written", stderr="")

        def fail(argv):
            return SimpleNamespace(returncode=1, stdout="", stderr="no display")

        for screenshot, expected in ((paint, {"exit": 0, "stdout": "written", "frame": "not-ready.png"}),
                                     (fail, {"exit": 1, "stderr": "no display"}),
                                     (refuse, {"error": "TimeoutExpired"})):
            journey, events = load_journey(), []

            def command(argv, **kwargs):
                if argv[1] == "screenshot":
                    events.append(Path(argv[-1]).name)
                    return screenshot(argv)
                return SimpleNamespace(returncode=1, stdout=json.dumps({"ready": False}), stderr="")

            vm = self.fake_vm()
            vm.cleanup = lambda: events.append("cleanup") or {"deleted": True}
            with self.subTest(screenshot=screenshot.__name__), patch.object(journey, "run", side_effect=command):
                outcome, manifest = self.run_main(journey, vm)
                self.assertIn("VM not ready", str(outcome))
                self.assertIn("VM not ready", manifest["error"])
                self.assertEqual((manifest["steps"], manifest["cleanup"]), ([], {"deleted": True}))
                self.assertEqual((events[0], events[-1]), ("not-ready.png", "cleanup"))
                capture = manifest["not_ready_capture"]
                self.assertEqual(capture["argv"][:3], ["corral", "screenshot", "qemu//local/x"])
                self.assertEqual("frame" in capture, screenshot is paint)
                for key, value in expected.items():
                    self.assertIn(str(value), str(capture[key]))

    def test_another_console_size_stops_the_run(self):
        journey = load_journey()
        with self.ready(journey, True):
            outcome, manifest = self.run_main(journey, self.fake_vm(), size=(1024, 768))
        self.assertIn("[1024, 768]", str(outcome))
        self.assertEqual(manifest["steps"], [])


class SummaryTests(unittest.TestCase):
    def manifest(self, order, layout_ok=True, basis=None):
        return {"image": {"ref": IMAGE, "booted_manifest_digest": "sha256:" + "b" * 64},
                "guest": {"packages": ["tuna-desktop 1.0.0beta.3-1"]}, "cleanup": {"deleted": True},
                "session_restore": {"shutdown_ordering": {"order": order, "basis": basis, "recorded_at_exit": None}},
                "steps": [{"id": "sr-reboot-power-menu", "result": "fail", "checks": [
                    {"name": summary.ORDERING_CHECK, "ok": order != "unknown"},
                    {"name": "stored session matches latest pre-reboot layout", "ok": layout_ok}]}]}

    def test_an_unknown_order_is_not_shown_as_a_lost_layout(self):
        text = summary.render(self.manifest("unknown"))
        steps, order = text.split("### Shutdown order at reboot")
        self.assertIn("| pass, except the shutdown order below |", steps)
        self.assertIn("- Result: fail\n- Order: unknown", order)
        self.assertIn("tuna-desktop 1.0.0beta.3-1", steps)

    def test_the_order_is_shown_with_the_evidence_it_rests_on(self):
        for basis, shown in (("journal", "journal"), ("store", "store"), (None, "none")):
            with self.subTest(basis=basis):
                text = summary.render(self.manifest("compositor_before_scope" if basis else "unknown", basis=basis))
                self.assertIn(f"- Basis: {shown}\n", text)
                self.assertEqual("before and after the reboot show" in text, basis == "store")

    def test_a_lost_layout_is_shown_with_the_restore_steps(self):
        text = summary.render(self.manifest("scope_before_compositor", layout_ok=False))
        self.assertIn("| fail | stored session matches latest pre-reboot layout |", text)
        self.assertIn("- Result: pass\n- Order: scope_before_compositor", text)

    def test_a_run_that_reached_no_step_says_so(self):
        text = summary.render({"error": "RuntimeError: a|b"})
        self.assertIn("**The run stopped:** RuntimeError: a\\|b", text)
        self.assertIn("none reached", text)
        self.assertIn("Not reached.", text)

    def test_the_ordering_check_name_is_the_journeys(self):
        self.assertIn(f"check('{summary.ORDERING_CHECK}'", (SCRIPTS / "tuna-corral-journey").read_text())


class WorkflowTests(unittest.TestCase):
    def test_workflow_checks_out_the_source_the_backend_pins(self):
        text = (SCRIPTS.parent / ".github/workflows/session-restore-journey.yml").read_text()
        self.assertEqual(re.search(r"repository: tuna-os/corral\n\s+ref: (\w+)", text)[1], corral_qemu.CORRAL_SOURCE)
        self.assertNotIn("secrets.", text)


if __name__ == "__main__":
    unittest.main()
