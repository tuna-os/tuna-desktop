#!/usr/bin/env python3
"""Protect the VM lane's Orca, Overview and search navigation proofs.

vm-boot-tests.py runs these too; CI runs that file.
"""
import importlib.machinery
import importlib.util
import io
import ast
import base64
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))

loader = importlib.machinery.SourceFileLoader("vm_boot_lane", str(Path(__file__).resolve().parents[1] / "tuna-vm-lane"))
spec = importlib.util.spec_from_loader(loader.name, loader)
lane = importlib.util.module_from_spec(spec)
loader.exec_module(lane)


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
        guard = next(n for n in observe.body if isinstance(n, ast.If) and "'locked'" in ast.unparse(n.test))
        for locked, unlock_prompt, admitted in ((False, False, True), (True, False, False),
                                                (True, True, True), (False, True, False)):
            scope = {"json": json, "unlock_prompt": unlock_prompt,
                     "state": SimpleNamespace(read_text=lambda: json.dumps({"locked": locked}))}
            code = compile(ast.Module(body=[guard], type_ignores=[]), module.__file__, "exec")
            with self.subTest(locked=locked, unlock_prompt=unlock_prompt):
                if admitted:
                    exec(code, scope)
                else:
                    with self.assertRaisesRegex(RuntimeError, "never queried"):
                        exec(code, scope)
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
            *([Node("password", "password text", "Password")] if mode == "unlock-prompt" else []),
            Node("restart", "button", "Restart…"), Node("search", "entry", "Search")])
        scope = {**vars(module), "nodes": [], "pending": [(app, 0, False)], "visited": 0,
                 "notification_frames": [], "notification_closes": [], "search_entries": [],
                 "target": {"showing": 0, "focused": 0, "present": 0}, "focused_roles": [],
                 "controlled": False, "end_session": mode == "end-session", "logout_name": None,
                 "notification": mode == "notification-banner", "fixture_control": False, "deadline": 8,
                 "unlock_prompt": mode == "unlock-prompt",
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

    def test_unlock_prompt_traversal_names_only_the_password_entry(self):
        scope, calls, _ = self.focus_mode_tree("unlock-prompt")
        self.assertEqual(scope["nodes"], [{"label": "Password", "role": "password text",
                                           "focused": True, "active": False}])
        self.assertEqual(calls, [("password", "name")], "nothing else on the lock screen is named")

    def test_password_typing_speech_counts_bullets_and_keeps_no_text(self):
        entries = [{"kind": "speech", "text": "\u25cf"}, {"kind": "interrupt"},
                   {"kind": "speech", "text": "\u25cf\u25cf private trailing"},
                   {"kind": "speech", "text": "\u25cf"}]
        self.assertEqual(lane.password_typing_speech(entries, "tuna"),
                         {"bullet_characters": 4, "plaintext_spoken": False})
        with self.assertRaises(RuntimeError):
            lane.password_typing_speech(["private malformed payload"], "tuna")

    def test_password_typing_speech_rejects_the_password_and_each_typed_character(self):
        for text in ("tuna", "Tuna", "user tuna entry", "t", "U", " n ", "a."):
            with self.subTest(text=text):
                actual = lane.password_typing_speech([{"kind": "speech", "text": text}], "tuna")
                self.assertEqual(actual, {"bullet_characters": 0, "plaintext_spoken": True})
        self.assertTrue(lane.password_typing_speech([{"kind": "key", "text": "t"}], "tuna")["plaintext_spoken"])
        self.assertFalse(lane.password_typing_speech([{"kind": "speech", "text": "password text"}],
                                                     "tuna")["plaintext_spoken"])

    def test_typing_capture_records_derived_values_without_audio_or_presenter_text(self):
        tree = ast.parse(Path(lane.__file__).read_text())
        capture = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "public_capture")
        start, end, before, after = OrcaPublicWindow().receipts()
        triggers = iter([before, after])
        pcm = base64.b64encode(b"\x00\x10" * 192000).decode()
        def run(action, *arguments):
            if action == "orca-speech-start":
                return {**start, "orca": "reader"}
            if action == "orca-speech-end":
                return {**end, "orca": "reader", "pcm": pcm,
                        "speech": [{"kind": "speech", "text": "private leaked words"}]}
            return {**next(triggers), "selection": {"orca": "reader"}}
        with tempfile.TemporaryDirectory() as out:
            scope = {"agent": SimpleNamespace(run=run), "os": os, "json": json, "evidence": out,
                     "time": SimpleNamespace(sleep=lambda seconds: None), "same_reader": lambda actual: True,
                     "public_speech_tokens": lane.public_speech_tokens,
                     "require_public_speech_window": lane.require_public_speech_window}
            exec(compile(ast.Module(body=[capture], type_ignores=[]), "actual-public-capture", "exec"), scope)
            derived = scope["public_capture"]("orca-unlock-typing", None, lambda: None,
                                              derive=lambda entries: {"entries": len(entries)})
            self.assertEqual(derived, {"entries": 1})
            self.assertEqual(os.listdir(out), ["orca-unlock-typing.json"], "typing audio is never kept")
            text = Path(out, "orca-unlock-typing.json").read_text()
            self.assertNotIn("private leaked", text)
            self.assertEqual(json.loads(text)["derived"], {"entries": 1})

    def unlock_gate(self, bullets=4, plaintext=False, unlocks=True):
        tree = ast.parse(Path(lane.__file__).read_text())
        gate = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "prove_unlock_speech")
        events, state = [], {"locked": False, "frames": 0}
        def keys(*chord):
            events.append(chord)
            if chord == ("meta_l", "l"):
                state["locked"] = True
        def type_text(text):
            events.append(("type", text))
        def run(action):
            if action == "orca-read":
                state["frames"] += 1
                return {"frames": state["frames"]}
            return {"state": {"locked": state["locked"]}}
        def await_state(predicate, timeout=None):
            if events[-1] == ("ret",) and unlocks:
                state["locked"] = False
            if not predicate({"state": {"locked": state["locked"]}}):
                raise RuntimeError("state deadline")
        def public_capture(label, expected, action, *also, derive=None):
            events.append((label, expected, *also))
            action()
            events.append("captured")
            if derive:
                return {"bullet_characters": bullets, "plaintext_spoken": plaintext}
        def pam_unlock():
            events.append("cleanup-unlock")
            state["locked"] = False
        scope = {"agent": SimpleNamespace(run=run), "qmp": SimpleNamespace(keys=keys, type_text=type_text),
                 "time": SimpleNamespace(sleep=lambda seconds: None), "await_state": await_state,
                 "await_keyboard": lambda stage, predicate: run("orca-read"), "public_capture": public_capture,
                 "public_focus": lambda label, locked: events.append(("focus", label, locked)),
                 "pam_unlock": pam_unlock, "running_session": lambda: "session", "same_reader": lambda actual: True,
                 "password_typing_speech": lane.password_typing_speech,
                 "restore_input": lambda: events.append("restore"),
                 "record": lambda name, ok, detail: events.append((name, ok))}
        exec(compile(ast.Module(body=[gate], type_ignores=[]), "actual-unlock-gate", "exec"), scope)
        return events, state, scope["prove_unlock_speech"]

    def test_unlock_gate_raises_the_prompt_types_by_key_and_unlocks(self):
        events, state, execute = self.unlock_gate()
        execute()
        self.assertEqual(events, [
            # The lock window speaks its title when it takes focus, so the
            # capture is already running when Super+L is pressed.
            ("orca-unlock-prompt", "password", "lock screen"), ("meta_l", "l"), ("ret",),
            ("focus", "Password", True), "captured",
            ("orca-unlock-typing", None), ("type", "t"), ("type", "u"), ("type", "n"), ("type", "a"), "captured",
            ("ret",), "restore", ("V-ORCA-SHELL-UNLOCK", True)])
        self.assertFalse(state["locked"])

    def test_unlock_gate_failure_never_leaves_the_session_locked(self):
        for arguments, message in (({"bullets": 3}, "bullet"), ({"plaintext": True}, "plaintext"),
                                   ({"unlocks": False}, "state deadline")):
            events, state, execute = self.unlock_gate(**arguments)
            with self.subTest(message=message):
                with self.assertRaisesRegex(RuntimeError, message):
                    execute()
                self.assertEqual(events[-2:], [("esc",), "cleanup-unlock"])
                self.assertFalse(state["locked"])
                self.assertNotIn(("V-ORCA-SHELL-UNLOCK", True), events)

    def test_public_speech_tokens_keep_only_the_fixed_lock_screen_title(self):
        entries = [{"kind": "speech", "text": "Lock Screen frame"},
                   {"kind": "speech", "text": "private lock text"}]
        self.assertEqual(lane.public_speech_tokens(entries), ["lock screen"])
        self.assertEqual(lane.public_speech_tokens([{"kind": "speech", "text": "Lock Screensaver"},
                                                    {"kind": "speech", "text": "password text"}]), ["password"])

    def test_unlock_prompt_capture_requires_the_lock_screen_title(self):
        tree = ast.parse(Path(lane.__file__).read_text())
        capture = next(n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "public_capture")
        for spoken, passes in ((["Lock Screen frame", "Password password text"], True),
                               (["Password password text"], False)):
            start, end, before, after = OrcaPublicWindow().receipts()
            triggers = iter([before, after])
            pcm = base64.b64encode(b"\x00\x10" * 192000).decode()
            def run(action, *arguments):
                if action == "orca-speech-start":
                    return {**start, "orca": "reader"}
                if action == "orca-speech-end":
                    return {**end, "orca": "reader", "pcm": pcm,
                            "speech": [{"kind": "speech", "text": text} for text in spoken]}
                return {**next(triggers), "selection": {"orca": "reader"}}
            with self.subTest(spoken=spoken), tempfile.TemporaryDirectory() as out:
                scope = {"agent": SimpleNamespace(run=run), "os": os, "json": json, "evidence": out,
                         "time": SimpleNamespace(sleep=lambda seconds: None), "same_reader": lambda actual: True,
                         "public_speech_tokens": lane.public_speech_tokens,
                         "require_public_speech_window": lane.require_public_speech_window}
                exec(compile(ast.Module(body=[capture], type_ignores=[]), "actual-public-capture", "exec"), scope)
                call = lambda: scope["public_capture"]("orca-unlock-prompt", "password", lambda: None, "lock screen")
                if passes:
                    call()
                else:
                    with self.assertRaisesRegex(RuntimeError, "presenter label"):
                        call()

    def test_public_speech_tokens_never_retain_arbitrary_presenter_text(self):
        entries = [{"kind": "speech", "text": "Search entry private trailing text"},
                   {"kind": "speech", "text": "Take Screenshot button"},
                   {"kind": "interrupt"}, {"kind": "speech", "text": "research private"}]
        self.assertEqual(lane.public_speech_tokens(entries), ["search", "take screenshot"])
        self.assertEqual(lane.public_speech_tokens([{ "kind": "speech", "text": "private filename"}]), [])
        with self.assertRaises(RuntimeError):
            lane.public_speech_tokens(["private malformed payload"])

    def test_public_speech_tokens_keep_only_the_fixed_notification_summary(self):
        entries = [{"kind": "speech", "text": "Notification, Tuna VM, Tuna Orca Notify, private body"},
                   {"kind": "speech", "text": "private notification"}]
        self.assertEqual(lane.public_speech_tokens(entries), ["tuna orca notify"])

    def notification_actions(self, locked, directory):
        file = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(file.read_text())
        helpers = [n for n in tree.body if isinstance(n, ast.FunctionDef)
                   and n.name in ("orca_notify", "orca_notify_close")]
        calls = []
        def call(*args, user=False):
            calls.append((args, user))
            return "u 7" if "Notify" in args else ""
        scope = {"call": call, "inventory": lambda: {"state": {"locked": locked}},
                 "ORCA_NOTIFICATION": Path(directory) / "notification"}
        exec(compile(ast.Module(body=helpers, type_ignores=[]), str(file), "exec"), scope)
        return scope, calls

    def test_notification_fixture_is_the_real_notify_call_and_is_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            scope, calls = self.notification_actions(False, directory)
            self.assertEqual(scope["orca_notify"](), {"notification_id": 7})
            args, user = calls[0]
            self.assertTrue(user)
            self.assertEqual(args[:6], ("busctl", "--user", "call", "org.freedesktop.Notifications",
                                        "/org/freedesktop/Notifications", "org.freedesktop.Notifications"))
            self.assertEqual(args[6], "Notify")
            self.assertIn("Tuna Orca Notify", args)
            self.assertEqual(scope["orca_notify_close"](), {"closed_id": 7})
            self.assertEqual(calls[1][0][6:], ("CloseNotification", "u", "7"))
            self.assertEqual(scope["orca_notify_close"](), {"closed_id": None})
            self.assertEqual(len(calls), 2)

    def test_notification_fixture_refuses_a_locked_session(self):
        with tempfile.TemporaryDirectory() as directory:
            scope, calls = self.notification_actions(True, directory)
            with self.assertRaisesRegex(RuntimeError, "unlocked"):
                scope["orca_notify"]()
            self.assertEqual(calls, [])

    def test_notification_gate_captures_arrival_and_focus_then_always_closes(self):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        gate = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and n.finalbody
                    and "orca-notify-close" in ast.unparse(n.finalbody[0]))
        for fail in (False, True):
            events = []
            def public_capture(label, expected, action):
                events.append((label, expected))
                action()
                if fail:
                    raise RuntimeError("no speech")
            scope = {"public_capture": public_capture,
                     "agent": SimpleNamespace(run=lambda action: events.append(action)),
                     "qmp": SimpleNamespace(keys=lambda *chord: events.append(chord))}
            code = compile(ast.Module(body=[gate], type_ignores=[]), str(file), "exec")
            if fail:
                with self.assertRaisesRegex(RuntimeError, "no speech"):
                    exec(code, scope)
                self.assertEqual(events[-1], "orca-notify-close")
            else:
                exec(code, scope)
                self.assertEqual(events, [
                    ("orca-notification-arrival", "tuna orca notify"), "orca-notify",
                    ("orca-notification-focus", "tuna orca notify"), ("meta_l", "n"),
                    "orca-notify-close"])

    def test_public_speech_tokens_keep_only_the_fixed_run_dialog_title(self):
        entries = [{"kind": "speech", "text": "Run a Command text. private-command"},
                   {"kind": "speech", "text": "run a commander"}]
        self.assertEqual(lane.public_speech_tokens(entries), ["run a command"])

    def test_public_speech_tokens_keep_only_the_fixed_logout_dialog_words(self):
        entries = [{"kind": "speech", "text": "Log Out Private Name"},
                   {"kind": "speech", "text": "Cancel button"},
                   {"kind": "speech", "text": "You will be logged out; cancelled"}]
        self.assertEqual(lane.public_speech_tokens(entries), ["cancel", "log out"])
        self.assertEqual(lane.public_speech_tokens(entries[2:]), [])

    def test_focus_receipt_names_the_logout_dialog_buttons_by_fixed_labels(self):
        module = self.focus_module()
        for label in ("Cancel", "Log Out"):
            self.assertEqual(module.public_node(label, "push button", True, True, False),
                             {"label": label, "role": "push button", "focused": True, "active": False})
        self.assertIsNone(module.public_node("Log Out Private Name", "push button", True, True, False))

    def test_public_speech_tokens_keep_only_the_fixed_keyring_prompt_words(self):
        entries = [{"kind": "speech", "text": "Unlock Private Keyring Password password text."},
                   {"kind": "speech", "text": "Cancel button"}]
        self.assertEqual(lane.public_speech_tokens(entries), ["cancel", "password"])

    def test_focus_receipt_names_the_keyring_password_entry(self):
        module = self.focus_module()
        self.assertEqual(module.public_node("Password", "password text", True, True, False),
                         {"label": "Password", "role": "password text", "focused": True, "active": False})
        self.assertIsNone(module.public_node("Private Password", "password text", True, True, False))
        self.assertIsNone(module.public_node("Cancel", "password text", True, True, False))

    def keyring_gate(self, fault=None):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        names = ("public_focus", "running_session", "keyring_guest", "keyring_locked", "open_keyring_prompt",
                 "focus_keyring_cancel", "close_keyring_prompt", "restore_login_keyring")
        helpers = [n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name in names]
        parent = next(n for n in ast.walk(tree) if isinstance(n, ast.Try)
                      and any(ast.unparse(s).startswith("keyring_session = ") for s in n.body))
        start = next(i for i, n in enumerate(parent.body)
                     if ast.unparse(n).startswith("keyring_session = "))
        end = next(i for i, n in enumerate(parent.body)
                   if ast.unparse(n).startswith("record('V-ORCA-SHELL-KEYRING'"))
        events, clock = [], iter(range(1000))
        state = {"locked": False, "screen": False, "focus": None, "completed": None, "inventories": 0}
        def keys(*chord):
            events.append(chord)
            if chord == ("tab",) and state["focus"]:
                state["focus"] = "Cancel"
            elif chord == ("esc",) and state["focus"] and fault != "stuck":
                state["focus"] = None
                if fault != "never-dismissed":
                    state["completed"] = {"dismissed": True}
                if fault == "cancel-unlocks":
                    state["locked"] = False
            elif chord == ("meta_l", "l"):
                state["screen"] = True
        def run(action, *arguments):
            if action.startswith("keyring-"):
                events.append(action)
            if action == "inventory":
                state["inventories"] += 1
                ticks = 2 if fault == "restarted" and state["inventories"] > 1 else 1
                return {"state": {"locked": state["screen"]}, "session": {"Id": "3"}, "processes": [
                    {"executable": "tuna-shell-gtk", "pid": 9, "start_ticks": ticks}]}
            if action == "orca-read":
                return "reader"
            if action == "keyring-state":
                return {"locked": state["locked"], "prompt": state["focus"] is not None}
            if action == "keyring-lock":
                state["locked"] = True
                return {"locked": ["login"], "prompt": False}
            if action == "keyring-prompt-request":
                if fault == "request-fails":
                    return {"fixture_error": "no unit"}
                state["focus"] = "Password"
                return {"requested": True}
            if action == "keyring-prompt-result":
                return {"completed": state["completed"]}
            if action == "keyring-prompt-close":
                state["focus"] = None
                return {"running": False}
            if action == "keyring-unlock-fixture":
                state["locked"] = False
                return {}
            controls = [] if state["focus"] is None else [
                {"label": label, "role": role, "focused": label == state["focus"]}
                for label, role in (("Password", "password text"), ("Cancel", "push button"))]
            return {"orca": "reader", "focus": {"principal": "shell", "atspi_owner": ":1.2",
                                               "public_controls": controls}}
        def public_capture(label, expected, action, *also):
            events.append((label, expected, *also))
            action()
            if label == fault:
                raise RuntimeError("no speech")
        def pam_unlock():
            events.append("pam")
            state["screen"] = False
            if fault != "pam-leaves-locked":
                state["locked"] = False
        scope = {"public_capture": public_capture, "agent": SimpleNamespace(run=run),
                 "qmp": SimpleNamespace(keys=keys), "pam_unlock": pam_unlock,
                 "await_state": lambda predicate, timeout=15: None, "shell_control": lane.shell_control,
                 "await_keyboard": lambda stage, predicate: events.append(stage),
                 "time": SimpleNamespace(monotonic=lambda: next(clock), sleep=lambda seconds: None),
                 "navigation": [], "same_reader": lambda actual: actual == "reader",
                 "shell_identity": "shell", "shell_owner": ":1.2",
                 "restore_input": lambda: events.append("restore"),
                 "record": lambda name, ok, detail: events.append((name, ok))}
        code = compile(ast.Module(body=helpers + parent.body[start:end + 1], type_ignores=[]),
                       str(file), "exec")
        return events, state, lambda: exec(code, scope)

    def test_keyring_gate_reads_cancels_and_restores_the_login_keyring(self):
        events, state, execute = self.keyring_gate()
        execute()
        order = [event for event in events if event not in ("keyring-state", "keyring-prompt-result")]
        self.assertEqual(order, [
            "keyring-lock", ("orca-keyring-prompt", "password"), "keyring-prompt-request",
            ("orca-keyring-cancel", "cancel"), ("tab",), ("esc",), "keyring-prompt-close",
            ("meta_l", "l"), "pam", "keyring-restored", "restore", ("V-ORCA-SHELL-KEYRING", True)])
        self.assertFalse(state["locked"])

    def test_keyring_gate_closes_the_prompt_and_restores_after_any_failure(self):
        for fault, message in (("request-fails", "no unit"), ("orca-keyring-prompt", "no speech"),
                               ("orca-keyring-cancel", "no speech"), ("stuck", "did not close"),
                               ("cancel-unlocks", "unlocked"), ("restarted", "disturbed"),
                               ("never-dismissed", "not told")):
            events, state, execute = self.keyring_gate(fault)
            with self.subTest(fault=fault):
                with self.assertRaisesRegex(RuntimeError, message):
                    execute()
                self.assertNotIn(("V-ORCA-SHELL-KEYRING", True), events)
                self.assertIn("keyring-prompt-close", events)
                self.assertIn(("esc",), events)
                self.assertFalse(state["locked"])

    def test_keyring_gate_fails_when_the_lock_screen_leaves_the_keyring_locked(self):
        events, state, execute = self.keyring_gate("pam-leaves-locked")
        with self.assertRaisesRegex(RuntimeError, "did not unlock"):
            execute()
        self.assertIn("keyring-unlock-fixture", events)
        self.assertNotIn(("V-ORCA-SHELL-KEYRING", True), events)

    def test_keyring_prompt_actions_request_without_blocking_and_clean_up(self):
        file = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(file.read_text())
        names = ("keyring_prompt_request", "keyring_prompt_result", "keyring_prompt_close")
        helpers = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in names]
        calls, keyring = [], {"locked": True, "prompt": False}
        with tempfile.TemporaryDirectory() as folder:
            result = Path(folder, "result.json")
            scope = {"json": json, "sys": sys, "keyring_state": lambda: keyring,
                     "call": lambda *args, **how: calls.append((args, how)) or "",
                     "KEYRING_PROMPT_RESULT": result, "KEYRING_PROMPT_UNIT": "prompt.service",
                     "KEYRING_PROMPT_CLIENT": "client"}
            exec(compile(ast.Module(body=helpers, type_ignores=[]), str(file), "exec"), scope)
            result.write_text("stale")
            self.assertEqual(scope["keyring_prompt_request"](), {"requested": True})
            self.assertFalse(result.exists())
            self.assertEqual(calls[-1][0][:4], ("systemd-run", "--user", "--collect", "--unit=prompt.service"))
            self.assertEqual(calls[-1][1], {"user": True})
            self.assertEqual(scope["keyring_prompt_result"](), {"completed": None})
            result.write_text('{"dismissed": true}')
            self.assertEqual(scope["keyring_prompt_result"](), {"completed": {"dismissed": True}})
            self.assertEqual(scope["keyring_prompt_close"](), {"running": False})
            self.assertEqual(calls[-1][0], ("systemctl", "--user", "stop", "prompt.service"))
            self.assertFalse(result.exists())
            keyring["locked"] = False
            with self.assertRaisesRegex(RuntimeError, "locked"):
                scope["keyring_prompt_request"]()

    def test_end_session_layer_action_reports_only_that_layer(self):
        file = Path(__file__).resolve().parents[2] / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        tree = ast.parse(file.read_text())
        helper = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "end_session_layer")
        for layers, showing in ((["tuna-panel"], False), (["tuna-panel", "tuna-shell-end-session"], True),
                                ([], False), (None, None)):
            state = {} if layers is None else {"layers": [{"namespace": name} for name in layers]}
            scope = {"json": json, "STATE": SimpleNamespace(read_text=lambda: json.dumps(state))}
            exec(compile(ast.Module(body=[helper], type_ignores=[]), str(file), "exec"), scope)
            if showing is None:
                with self.assertRaises(KeyError):
                    scope["end_session_layer"]()
            else:
                self.assertEqual(scope["end_session_layer"](), {"showing": showing})

    def logout_gate(self, speech_fails=None, stuck=False, restarted=False):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        names = ("public_focus", "running_session", "open_logout_dialog", "focus_logout_confirm",
                 "close_logout_dialog")
        helpers = [n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name in names]
        gate = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and n.finalbody
                    and ast.unparse(n.finalbody[0]) == "close_logout_dialog()")
        parent = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and gate in n.body)
        start = next(i for i, n in enumerate(parent.body)
                     if ast.unparse(n).startswith("logout_session = "))
        end = next(i for i, n in enumerate(parent.body)
                   if ast.unparse(n).startswith("record('V-ORCA-SHELL-LOGOUT'"))
        events, clock, shown = [], iter(range(1000)), {"focus": None, "inventories": 0}
        def keys(*chord):
            events.append(chord)
            if chord == ("ret",):
                shown["focus"] = "Cancel"
            elif chord == ("tab",):
                shown["focus"] = "Log Out"
            elif chord == ("esc",) and not stuck:
                shown["focus"] = None
        def run(action, *arguments):
            if action == "inventory":
                shown["inventories"] += 1
                ticks = 2 if restarted and shown["inventories"] > 1 else 1
                return {"session": {"Id": "3"}, "processes": [
                    {"executable": "tuna-shell-gtk", "pid": 9, "start_ticks": ticks}]}
            if action == "end-session-layer":
                return {"showing": shown["focus"] is not None}
            if action == "orca-read":
                return "reader"
            controls = [] if shown["focus"] is None else [
                {"label": label, "role": "push button", "focused": label == shown["focus"]}
                for label in ("Cancel", "Log Out")]
            return {"orca": "reader", "focus": {"principal": "shell", "atspi_owner": ":1.2",
                                               "public_controls": controls}}
        def public_capture(label, expected, action, *also):
            events.append((label, expected, *also))
            action()
            if label == speech_fails:
                raise RuntimeError("no speech")
        def open_row(qmp, agent, row, press=True):
            events.append(("row", row, press))
        scope = {"public_capture": public_capture, "agent": SimpleNamespace(run=run),
                 "qmp": SimpleNamespace(keys=keys), "open_power_menu_row": open_row,
                 "shell_control": lane.shell_control, "END_SESSION_CASES": lane.END_SESSION_CASES,
                 "time": SimpleNamespace(monotonic=lambda: next(clock),
                                         sleep=lambda seconds: events.append(("sleep", seconds))),
                 "navigation": [], "same_reader": lambda actual: actual == "reader",
                 "shell_identity": "shell", "shell_owner": ":1.2",
                 "restore_input": lambda: events.append("restore"),
                 "record": lambda name, ok, detail: events.append((name, ok))}
        code = compile(ast.Module(body=helpers + parent.body[start:end + 1], type_ignores=[]),
                       str(file), "exec")
        return events, lambda: exec(code, scope)

    def test_logout_gate_settles_the_row_then_opens_reads_and_cancels(self):
        events, execute = self.logout_gate()
        execute()
        self.assertEqual(events, [
            ("row", "Log Out…", False), ("sleep", 2),
            ("orca-logout-dialog", "log out", "cancel"), ("ret",),
            ("orca-logout-confirm", "log out"), ("tab",), ("esc",),
            "restore", ("V-ORCA-SHELL-LOGOUT", True)])

    def test_logout_gate_escapes_after_either_failed_capture_without_confirming(self):
        for capture in ("orca-logout-dialog", "orca-logout-confirm"):
            events, execute = self.logout_gate(speech_fails=capture)
            with self.subTest(capture=capture):
                with self.assertRaisesRegex(RuntimeError, "no speech"):
                    execute()
                self.assertEqual(events[-1], ("esc",))
                self.assertEqual(events.count(("ret",)), 1)

    def test_logout_gate_fails_when_the_dialog_stays_or_the_shell_restarts(self):
        for arguments, message in (({"stuck": True}, "did not close"), ({"restarted": True}, "disturbed")):
            events, execute = self.logout_gate(**arguments)
            with self.subTest(message=message):
                with self.assertRaisesRegex(RuntimeError, message):
                    execute()
                self.assertNotIn(("V-ORCA-SHELL-LOGOUT", True), events)

    def calendar_gate(self, speech_fails=None, stuck=False, restarted=False, before=()):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        names = ("public_focus", "running_session", "count_calendar_tabs", "open_calendar",
                 "focus_next_month", "close_calendar")
        helpers = [n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name in names]
        gate = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and n.finalbody
                    and ast.unparse(n.finalbody[0]) == "close_calendar()")
        parent = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and gate in n.body)
        start = next(i for i, n in enumerate(parent.body)
                     if ast.unparse(n).startswith("calendar_session = "))
        end = next(i for i, n in enumerate(parent.body)
                   if ast.unparse(n).startswith("record('V-ORCA-SHELL-CALENDAR'"))
        events, clock, shown = [], iter(range(1000)), {"focus": None, "inventories": 0}
        def keys(*chord):
            events.append(chord)
            stops = [*before, "Previous month", "Next month"]
            if chord == ("meta_l", "v"):
                shown["focus"] = stops[0]
            elif chord == ("tab",):
                shown["focus"] = stops[stops.index(shown["focus"]) + 1]
            elif chord == ("esc",) and not stuck:
                shown["focus"] = None
        def run(action, *arguments):
            if action == "inventory":
                shown["inventories"] += 1
                ticks = 2 if restarted and shown["inventories"] > 1 else 1
                return {"session": {"Id": "3"}, "processes": [
                    {"executable": "tuna-shell-gtk", "pid": 9, "start_ticks": ticks}]}
            if action == "orca-read":
                return "reader"
            controls = [] if shown["focus"] is None else [
                {"label": label, "role": "push button", "focused": label == shown["focus"]}
                for label in ("Previous month", "Next month")]
            return {"orca": "reader", "focus": {"principal": "shell", "atspi_owner": ":1.2",
                                               "public_controls": controls}}
        def public_capture(label, expected, action, *also):
            events.append((label, expected, *also))
            action()
            if label == speech_fails:
                raise RuntimeError("no speech")
        scope = {"public_capture": public_capture, "agent": SimpleNamespace(run=run),
                 "qmp": SimpleNamespace(keys=keys, type_text=lambda text: self.fail("the calendar takes no text")),
                 "shell_control": lane.shell_control,
                 "time": SimpleNamespace(monotonic=lambda: next(clock), sleep=lambda seconds: None),
                 "navigation": [], "same_reader": lambda actual: actual == "reader",
                 "shell_identity": "shell", "shell_owner": ":1.2",
                 "restore_input": lambda: events.append("restore"),
                 "record": lambda name, ok, detail: events.append((name, ok))}
        code = compile(ast.Module(body=helpers + parent.body[start:end + 1], type_ignores=[]),
                       str(file), "exec")
        return events, lambda: exec(code, scope)

    def test_calendar_gate_opens_on_previous_month_tabs_once_and_closes(self):
        events, execute = self.calendar_gate()
        execute()
        self.assertEqual(events, [
            ("meta_l", "v"), ("esc",),
            ("orca-calendar", "previous month"), ("meta_l", "v"),
            ("orca-calendar-next", "next month"), ("tab",), ("esc",),
            "restore", ("V-ORCA-SHELL-CALENDAR", True)])

    def test_calendar_gate_tabs_past_the_message_list_in_one_go(self):
        events, execute = self.calendar_gate(before=("a notification", "Clear"))
        execute()
        self.assertEqual(events, [
            ("meta_l", "v"), ("tab",), ("tab",), ("esc",),
            ("orca-calendar", "previous month"), ("meta_l", "v"), ("tab",), ("tab",),
            ("orca-calendar-next", "next month"), ("tab",), ("esc",),
            "restore", ("V-ORCA-SHELL-CALENDAR", True)])

    def test_calendar_gate_fails_when_previous_month_is_out_of_reach(self):
        events, execute = self.calendar_gate(before=[f"notification {n}" for n in range(13)])
        with self.assertRaisesRegex(RuntimeError, "physical keyboard focus"):
            execute()
        self.assertEqual(events[-1], ("esc",))
        self.assertNotIn(("orca-calendar", "previous month"), events)

    def test_calendar_gate_escapes_after_either_failed_capture(self):
        for capture in ("orca-calendar", "orca-calendar-next"):
            events, execute = self.calendar_gate(speech_fails=capture)
            with self.subTest(capture=capture):
                with self.assertRaisesRegex(RuntimeError, "no speech"):
                    execute()
                self.assertEqual(events[-1], ("esc",))
                self.assertNotIn(("V-ORCA-SHELL-CALENDAR", True), events)

    def test_calendar_gate_fails_when_the_calendar_stays_or_the_shell_restarts(self):
        for arguments, message in (({"stuck": True}, "did not close"), ({"restarted": True}, "disturbed")):
            events, execute = self.calendar_gate(**arguments)
            with self.subTest(message=message):
                with self.assertRaisesRegex(RuntimeError, message):
                    execute()
                self.assertNotIn(("V-ORCA-SHELL-CALENDAR", True), events)

    def test_public_speech_tokens_keep_only_the_fixed_calendar_button_names(self):
        entries = [{"kind": "speech", "text": "Previous month button"},
                   {"kind": "speech", "text": "Next month"},
                   {"kind": "speech", "text": "07 button"},
                   {"kind": "speech", "text": "Monday, March 9 2026"}]
        self.assertEqual(lane.public_speech_tokens(entries), ["next month", "previous month"])
        self.assertEqual(lane.public_speech_tokens(entries[2:]), [])

    def test_focus_receipt_names_only_the_fixed_calendar_buttons(self):
        module = self.focus_module()
        for label in ("Previous month", "Next month"):
            self.assertEqual(module.public_node(label, "push button", True, True, False),
                             {"label": label, "role": "push button", "focused": True, "active": False})
        self.assertIsNone(module.public_node("07", "push button", True, True, False))
        self.assertIsNone(module.public_node("March 2026", "push button", True, True, False))
        self.assertIsNone(module.public_node("Next month", "push button", False, True, False))

    def switcher_gate(self, order=("input", "disks"), speech_fails=False, restarted=False,
                      new_reader=False, steals_focus=False):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        names = ("running_session", "switcher_key", "release_switcher", "await_focused",
                 "focus_disks", "select_disks")
        helpers = [n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name in names]
        gate = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and n.finalbody
                    and ast.unparse(n.finalbody[0]) == "release_switcher()"
                    and "orca-switcher" in ast.unparse(n))
        parent = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and gate in n.body)
        start = next(i for i, n in enumerate(parent.body)
                     if ast.unparse(n).startswith("switcher_held = "))
        end = next(i for i, n in enumerate(parent.body)
                   if ast.unparse(n).startswith("record('V-ORCA-SHELL-SWITCHER'"))
        events, clock = [], iter(tick / 10 for tick in range(10000))
        # Most recently used first, as the compositor orders its switcher.
        windows, keyboard, inventories = list(order), {"alt": False, "tabs": 0}, [0]
        def cmd(command, **arguments):
            (event,) = arguments["events"]
            name, down = event["data"]["key"]["data"], event["data"]["down"]
            events.append((name, down))
            if name == "alt":
                if not down and keyboard["tabs"]:
                    windows.insert(0, windows.pop(keyboard["tabs"] % len(windows)))
                keyboard.update(alt=down, tabs=0)
            elif down and keyboard["alt"]:
                keyboard["tabs"] += 1
        def run(action, *arguments):
            if action == "orca-read":
                return "other" if new_reader else "reader"
            inventories[0] += 1
            captured = any(event == "captured" for event in events)
            return {"session": {"Id": "3"}, "state": {"focused": windows[0]}, "processes": [
                {"executable": "tuna-shell-gtk", "pid": 9,
                 "start_ticks": 2 if restarted and captured else 1}]}
        def public_capture(label, expected, action):
            events.append((label, expected))
            events.append(("receipt", action()))
            if steals_focus:
                windows.insert(0, windows.pop(windows.index("disks")))
            events.append("captured")
            if speech_fails:
                raise RuntimeError("no speech")
        def restore_input():
            windows.insert(0, windows.pop(windows.index("input")))
            events.append("restore")
        scope = {"public_capture": public_capture, "agent": SimpleNamespace(run=run),
                 "qmp": SimpleNamespace(cmd=cmd),
                 "time": SimpleNamespace(monotonic=lambda: next(clock), sleep=lambda seconds: None),
                 "same_reader": lambda actual: actual == "reader",
                 "disks_window": "disks", "input_window": "input", "restore_input": restore_input,
                 "record": lambda name, ok, detail: events.append((name, ok))}
        code = compile(ast.Module(body=helpers + parent.body[start:end + 1], type_ignores=[]),
                       str(file), "exec")
        return events, lambda: exec(code, scope)

    SWITCHER_CAPTURE = [("orca-switcher", "disks"), ("alt", True), ("tab", True), ("tab", False),
                        ("receipt", {"focused_window": "input"}), "captured", ("alt", False)]

    def test_switcher_gate_holds_alt_through_the_capture_and_restores_input(self):
        events, execute = self.switcher_gate()
        execute()
        self.assertEqual(events[events.index(("orca-switcher", "disks")):],
                         self.SWITCHER_CAPTURE + ["restore", ("V-ORCA-SHELL-SWITCHER", True)])

    def test_switcher_gate_selects_disks_whatever_order_earlier_gates_left(self):
        for order in (("input", "files", "disks"), ("files", "monitor", "input", "disks"),
                      ("disks", "input", "files")):
            events, execute = self.switcher_gate(order=order)
            with self.subTest(order=order):
                execute()
                self.assertEqual(events[-1], ("V-ORCA-SHELL-SWITCHER", True))

    def test_switcher_gate_releases_alt_after_a_failed_capture(self):
        events, execute = self.switcher_gate(speech_fails=True)
        with self.assertRaisesRegex(RuntimeError, "no speech"):
            execute()
        self.assertEqual(events[events.index(("orca-switcher", "disks")):], self.SWITCHER_CAPTURE)

    def test_switcher_gate_fails_when_focus_moves_or_the_session_or_reader_changes(self):
        for arguments, message in (({"steals_focus": True}, "while Alt was held"),
                                   ({"restarted": True}, "disturbed"), ({"new_reader": True}, "disturbed")):
            events, execute = self.switcher_gate(**arguments)
            with self.subTest(message=message):
                with self.assertRaisesRegex(RuntimeError, message):
                    execute()
                self.assertIn(("alt", False), events)
                self.assertNotIn(("V-ORCA-SHELL-SWITCHER", True), events)

    def panel_gate(self, speech_fails=None, stuck=False, restarted=False):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        names = ("public_focus", "running_session", "open_panel", "focus_panel_clock", "close_panel")
        helpers = [n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name in names]
        gate = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and n.finalbody
                    and ast.unparse(n.finalbody[0]) == "close_panel()")
        parent = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and gate in n.body)
        start = next(i for i, n in enumerate(parent.body)
                     if ast.unparse(n).startswith("panel_session = "))
        end = next(i for i, n in enumerate(parent.body)
                   if ast.unparse(n).startswith("record('V-ORCA-SHELL-PANEL'"))
        events, clock, shown = [], iter(range(1000)), {"focus": None, "inventories": 0}
        def keys(*chord):
            events.append(chord)
            if chord == ("ctrl", "alt", "tab"):
                shown["focus"] = "Activities"
            elif chord == ("tab",):
                shown["focus"] = "Date and Time"
            elif chord == ("esc",):
                if stuck == "Activities":
                    shown["focus"] = "Activities"
                elif not stuck:
                    shown["focus"] = None
        def run(action, *arguments):
            if action == "inventory":
                shown["inventories"] += 1
                ticks = 2 if restarted and shown["inventories"] > 1 else 1
                return {"session": {"Id": "3"}, "processes": [
                    {"executable": "tuna-shell-gtk", "pid": 9, "start_ticks": ticks}]}
            if action == "orca-read":
                return "reader"
            controls = [
                {"label": "Activities", "role": "toggle button", "focused": shown["focus"] == "Activities"},
                {"label": "Date and Time", "role": "push button", "focused": False},
                {"label": "Date and Time", "role": "menu", "focused": shown["focus"] == "Date and Time"}]
            return {"orca": "reader", "focus": {"principal": "shell", "atspi_owner": ":1.2",
                                               "public_controls": controls}}
        def public_capture(label, expected, action, *also):
            events.append((label, expected, *also))
            action()
            if label == speech_fails:
                raise RuntimeError("no speech")
        scope = {"public_capture": public_capture, "agent": SimpleNamespace(run=run),
                 "qmp": SimpleNamespace(keys=keys, type_text=lambda text: self.fail("the top bar takes no text")),
                 "shell_control": lane.shell_control,
                 "time": SimpleNamespace(monotonic=lambda: next(clock), sleep=lambda seconds: None),
                 "navigation": [], "same_reader": lambda actual: actual == "reader",
                 "shell_identity": "shell", "shell_owner": ":1.2",
                 "restore_input": lambda: events.append("restore"),
                 "record": lambda name, ok, detail: events.append((name, ok))}
        code = compile(ast.Module(body=helpers + parent.body[start:end + 1], type_ignores=[]),
                       str(file), "exec")
        return events, lambda: exec(code, scope)

    def test_panel_gate_focuses_activities_tabs_to_date_and_time_and_closes(self):
        events, execute = self.panel_gate()
        execute()
        self.assertEqual(events, [
            ("orca-panel", "activities"), ("ctrl", "alt", "tab"),
            ("orca-panel-clock", "date and time"), ("tab",), ("esc",),
            "restore", ("V-ORCA-SHELL-PANEL", True)])

    def test_panel_gate_escapes_after_either_failed_capture(self):
        for capture in ("orca-panel", "orca-panel-clock"):
            events, execute = self.panel_gate(speech_fails=capture)
            with self.subTest(capture=capture):
                with self.assertRaisesRegex(RuntimeError, "no speech"):
                    execute()
                self.assertEqual(events[-1], ("esc",))
                self.assertNotIn(("V-ORCA-SHELL-PANEL", True), events)

    def test_panel_gate_fails_when_panel_focus_remains_or_the_shell_restarts(self):
        for arguments, message in (({"stuck": True}, "did not leave"),
                                   ({"stuck": "Activities"}, "did not leave"),
                                   ({"restarted": True}, "disturbed")):
            events, execute = self.panel_gate(**arguments)
            with self.subTest(arguments=arguments):
                with self.assertRaisesRegex(RuntimeError, message):
                    execute()
                self.assertNotIn(("V-ORCA-SHELL-PANEL", True), events)

    def test_public_speech_tokens_keep_only_the_fixed_panel_control_names(self):
        entries = [{"kind": "speech", "text": "Activities toggle button not pressed"},
                   {"kind": "speech", "text": "Date and Time menu Dec 28 22:14"},
                   {"kind": "speech", "text": "Dec 28 22:14"},
                   {"kind": "speech", "text": "Monday, March 9 2026"},
                   {"kind": "speech", "text": "toggle button"},
                   {"kind": "speech", "text": "menu"}]
        self.assertEqual(lane.public_speech_tokens(entries), ["activities", "date and time"])
        self.assertEqual(lane.public_speech_tokens(entries[2:]), [])

    def test_focus_receipt_names_only_the_fixed_panel_controls(self):
        module = self.focus_module()
        for label, role in (("Activities", "toggle button"), ("Date and Time", "menu")):
            self.assertEqual(module.public_node(label, role, True, True, False),
                             {"label": label, "role": role, "focused": True, "active": False})
            self.assertIsNone(module.public_node(label, role, False, True, False))
        self.assertIsNone(module.public_node("System", "menu", True, True, False))
        self.assertIsNone(module.public_node("Dec 28 22:14", "menu", True, True, False))

    def test_power_menu_row_can_be_focused_without_pressing_it(self):
        for press, expected in ((False, [("meta_l", "s"), ("ret",)]),
                                (True, [("meta_l", "s"), ("ret",), ("ret",)])):
            keys = []
            controls = [{"label": label, "role": "push button", "focused": True}
                        for label in ("Power Off Menu", *lane.END_SESSION_ROWS)]
            agent = SimpleNamespace(run=lambda action: {"public_controls": controls})
            lane.open_power_menu_row(SimpleNamespace(keys=lambda *chord: keys.append(chord)),
                                     agent, "Log Out…", press=press)
            self.assertEqual(keys, expected)

    def test_focus_receipt_names_the_run_dialog_entry_by_its_fixed_title(self):
        module = self.focus_module()
        self.assertEqual(module.public_node("Run a Command", "text", True, True, False),
                         {"label": "Run a Command", "role": "text", "focused": True, "active": False})
        self.assertIsNone(module.public_node("Run a Command private", "text", True, True, False))

    def run_dialog_gate(self, receipts, speech_fails=False):
        file = Path(__file__).resolve().parents[1] / "tuna-vm-lane"
        tree = ast.parse(file.read_text())
        helpers = [n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef)
                   and n.name in ("public_focus", "open_run_dialog", "close_run_dialog")]
        gate = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and n.finalbody
                    and ast.unparse(n.finalbody[0]) == "close_run_dialog()")
        parent = next(n for n in ast.walk(tree) if isinstance(n, ast.Try) and gate in n.body)
        first = parent.body.index(gate)
        events, clock = [], iter(range(1000))
        def public_capture(label, expected, action):
            events.append((label, expected))
            action()
            if speech_fails:
                raise RuntimeError("no speech")
        def run(action, *arguments):
            controls = next(receipts)
            return {"orca": "reader", "focus": {"principal": "shell", "atspi_owner": ":1.2",
                                               "public_controls": controls}}
        scope = {"public_capture": public_capture, "agent": SimpleNamespace(run=run),
                 "qmp": SimpleNamespace(keys=lambda *chord: events.append(chord),
                                        type_text=lambda text: self.fail("the dialog takes no command")),
                 "time": SimpleNamespace(monotonic=lambda: next(clock), sleep=lambda seconds: None),
                 "navigation": [], "same_reader": lambda actual: actual == "reader",
                 "shell_identity": "shell", "shell_owner": ":1.2",
                 "restore_input": lambda: events.append("restore"),
                 "record": lambda name, ok, detail: events.append((name, ok))}
        code = compile(ast.Module(body=helpers + parent.body[first:first + 3], type_ignores=[]),
                       str(file), "exec")
        return events, lambda: exec(code, scope)

    ENTRY = {"label": "Run a Command", "role": "text", "focused": True}

    def test_run_dialog_gate_opens_by_key_and_closes_before_restoring_input(self):
        events, execute = self.run_dialog_gate(iter([[], [self.ENTRY], [self.ENTRY], []]))
        execute()
        self.assertEqual(events, [("orca-run-dialog", "run a command"), ("alt", "f2"), ("esc",),
                                  "restore", ("V-ORCA-SHELL-DIALOG", True)])

    def test_run_dialog_gate_escapes_after_a_failed_capture(self):
        events, execute = self.run_dialog_gate(iter([[self.ENTRY], []]), speech_fails=True)
        with self.assertRaisesRegex(RuntimeError, "no speech"):
            execute()
        self.assertEqual(events[-1], ("esc",))

    def test_run_dialog_gate_fails_when_escape_leaves_the_dialog_open(self):
        events, execute = self.run_dialog_gate(iter([[self.ENTRY]] * 100))
        with self.assertRaisesRegex(RuntimeError, "did not close"):
            execute()
        self.assertNotIn(("V-ORCA-SHELL-DIALOG", True), events)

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

    def test_the_typed_default_is_announced_before_the_result_capture(self):
        # The shell also speaks the default result half a second after the
        # typing (#352): inside the capture it could pass for focus speech.
        source = (Path(__file__).resolve().parents[1] / "tuna-vm-lane").read_text(encoding="utf-8")
        typed = source.index('qmp.type_text("disks")')
        capture = source.index('public_capture("orca-overview-result"')
        self.assertRegex(source[typed:capture], r"(?m)^ +time\.sleep\(2\)$")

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
        for role in sorted(self.module().PUBLIC_ROLES | {"other"}):
            with self.subTest(role=role):
                accepted=dict(good,focused_role_classes=[role])
                self.assertEqual(lane.safe_navigation_diagnostic(accepted),accepted)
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


class OrcaSettingsSwitch(unittest.TestCase):
    """V-ORCA-SETTINGS against a fake guest: stock Settings' Tab order, its
    Screen Reader switch and an Orca that follows the key. No VM."""

    class Machine:
        def __init__(self, fault=None):
            self.fault, self.enabled, self.settings, self.page, self.focus = fault, False, False, "panel", 0
            self.pid, self.starts, self.log = 0, 0, []
            if fault == "already-on":
                self.turn(True)

        def turn(self, on):
            self.enabled = on
            if on:
                self.starts += 1
                self.pid = 500 + self.starts
            elif self.fault != "off-keeps-reader":
                self.pid = 0

        def controls(self):
            return ["Search", "Seeing"] if self.page == "panel" else ["Back", "Screen Reader"]

        def keys(self, *names):
            self.log.append(("key", *names))
            if not self.settings:
                return
            if names == ("tab",):
                self.focus = (self.focus + 1) % len(self.controls())
            elif names == ("ret",):
                name = self.controls()[self.focus]
                if name == "Seeing":
                    self.page, self.focus = "seeing", 0
                    if self.fault == "page-starts-reader":
                        self.turn(True)
                elif name == "Screen Reader" and self.fault != "dead-switch":
                    self.turn(not self.enabled)

        def nodes(self):
            rows = []
            for index, name in enumerate(self.controls()):
                focused = index == self.focus
                if name != "Screen Reader":
                    rows.append({"role": "button", "name": name, "depth": 3, "focused": focused, "checked": False})
                    continue
                shown = self.enabled and not (self.fault == "reopen-shows-off" and self.log.count(("open",)) > 1)
                # A switch row, and the switch inside it under the same name.
                rows += [{"role": "switch", "name": name, "depth": 3, "focused": focused, "checked": shown},
                         {"role": "switch", "name": name, "depth": 4, "focused": False, "checked": shown}]
            return rows

        def run(self, action, *args, timeout=30):
            if action == "gates-orca-settings":
                operation = args[0]
                if operation == "settings":
                    self.log.append(("open",))
                    self.settings, self.page, self.focus = True, "panel", 0
                    if self.fault == "reopen-new-reader" and self.log.count(("open",)) > 1:
                        self.turn(True)
                    return {"pid": 7}
                if operation == "tree":
                    return {"nodes": self.nodes(),
                            "scene": {"focused": 3, "windows": [{"id": 3, "app_id": "org.gnome.Settings"}]}}
                if operation == "observe":
                    stray = [99] if self.fault == "stray-orca" else []
                    return {"orcas": stray + ([self.pid] if self.pid else [])}
                assert operation == "close", operation
                self.log.append(("close",))
                self.settings = False
                return {"closed": [7]}
            self.log.append((action,))
            if action == "orca-reset":
                self.turn(False)
                return {}
            assert action == "orca-read", action
            owner = f":1.{self.pid}" if self.pid else None
            return {"enabled": self.enabled, "pid": self.pid, "owner": owner, "start_ticks": self.pid * 10}

        def await_orca(self, enabled):
            actual = self.run("orca-read")
            if actual["enabled"] is not enabled or bool(actual["owner"]) is not enabled:
                raise RuntimeError(f"GNOME Screen Reader preference did not control Orca (enabled={enabled})")
            return actual

        def await_reaped(self, identity):
            if self.pid == identity[0]:
                raise RuntimeError("stopped Orca instance did not exit before restart")

    def gate(self, fault=None):
        import vm_orca_settings
        machine, results = self.Machine(fault), []
        with tempfile.TemporaryDirectory() as out, \
                patch.object(vm_orca_settings, "SETTLE", 0), patch.object(vm_orca_settings, "POLL", 0), \
                patch.object(vm_orca_settings, "TIMEOUT", 0.05):
            vm_orca_settings.run(machine, machine, out, lambda *row: results.append(row),
                                 machine.await_orca, machine.await_reaped)
            report = json.loads((Path(out) / "orca-settings.json").read_text())
        self.assertEqual([row[0] for row in results], ["V-ORCA-SETTINGS"])
        return results[0][1], results[0][2], machine, report

    def assert_restored(self, machine):
        self.assertFalse(machine.settings)
        self.assertFalse(machine.enabled)
        self.assertIn(("orca-reset",), machine.log)
        self.assertNotIn(("orca-on",), machine.log)
        self.assertNotIn(("orca-off",), machine.log)

    def test_the_switch_starts_and_stops_the_reader_in_order(self):
        ok, detail, machine, report = self.gate()
        self.assertTrue(ok, detail)
        self.assertEqual(report["steps"], ["off", "opened", "on", "reopened", "off-again"])
        self.assertEqual([entry for entry in machine.log if entry in (("open",), ("close",))],
                         [("open",), ("close",), ("open",), ("close",)])
        self.assertEqual(machine.starts, 1)
        self.assert_restored(machine)

    def test_each_broken_step_fails_with_its_reason_and_still_cleans_up(self):
        for fault, reason in (("already-on", "off:"), ("stray-orca", "off:"),
                              ("page-starts-reader", "opened:"), ("dead-switch", "on:"),
                              ("reopen-shows-off", "reopened:"), ("reopen-new-reader", "reopened:"),
                              ("off-keeps-reader", "off-again:")):
            with self.subTest(fault=fault):
                ok, detail, machine, report = self.gate(fault)
                self.assertFalse(ok)
                self.assertIn(reason, detail)
                self.assertFalse(machine.settings)
                self.assertIn(("orca-reset",), machine.log)
                self.assertNotIn(("orca-on",), machine.log)
                self.assertNotIn(("orca-off",), machine.log)

    def test_a_failed_cleanup_fails_the_gate_without_raising(self):
        ok, detail, machine, report = self.gate("off-keeps-reader")
        self.assertFalse(ok)
        self.assertIn("cleanup", detail)
        self.assertTrue(report["cleanup_errors"])

    def test_the_lane_runs_it_after_activation_and_fails_it_unreached(self):
        source = Path(lane.__file__).read_text()
        start = source.index('record("V-ORCA-ACTIVATION", False, orca_failure)')
        call = source.index("prove_orca_settings(qmp, agent, evidence, record, await_orca, await_reaped)")
        self.assertLess(start, call)
        self.assertLess(call, source.index('"audio-amplification-" + mode'))
        self.assertRegex(source, r"from vm_orca_settings import GATE as ORCA_SETTINGS_GATE\n\s+"
                                 r"results\.setdefault\(ORCA_SETTINGS_GATE, \(False,")

    def test_the_guest_probe_opens_the_accessibility_panel_and_only_reads(self):
        source = (Path(lane.__file__).parents[1] / "packaging/marlin/vm-lane/tuna-vm-desktop-gates").read_text()
        self.assertIn('action == "gates-orca-settings"', source)
        node = next(n for n in ast.parse(source).body
                    if isinstance(n, ast.FunctionDef) and n.name == "orca_settings")
        calls = []
        scope = {"start_settings": lambda key, panel: calls.append(panel) or {"pid": 7},
                 "orca_processes": lambda: [41],
                 "terminate": lambda pids, what: pids, "owned_processes": lambda name: [7]}
        exec(compile(ast.Module(body=[node], type_ignores=[]), "guest", "exec"), scope)
        self.assertEqual(scope["orca_settings"]("settings", "k"), {"pid": 7})
        self.assertEqual(calls, ["universal-access"])
        self.assertEqual(scope["orca_settings"]("observe", "k"), {"orcas": [41]})
        self.assertEqual(scope["orca_settings"]("close", "k"), {"closed": [7]})
        with self.assertRaises(ValueError):
            scope["orca_settings"]("set", "k")


if __name__ == "__main__":
    unittest.main()


class OrcaPersistGate(unittest.TestCase):
    """V-ORCA-PERSIST against a fake guest that restarts. No VM."""

    class Machine(OrcaSettingsSwitch.Machine):
        def __init__(self, fault=None):
            super().__init__(fault)
            self.boot, self.poisoned = 1, False

        def reboot(self):
            self.log.append(("reboot",))
            self.settings, self.pid = False, 0
            if self.fault != "same-boot":
                self.boot += 1
            if self.fault == "key-lost":
                self.enabled = False
            elif self.enabled and self.fault != "no-autostart":
                self.turn(True)

        def run(self, action, *args, timeout=30):
            if self.poisoned:
                raise OSError("guest agent connection is unusable")
            if self.fault == "hang-observe" and action == "gates-orca-settings" and args[0] == "tree":
                self.fault, self.poisoned = None, True
                raise TimeoutError("the probe hung")
            if action == "greeter":
                return {"boot_id": f"boot-{self.boot}"}
            actual = super().run(action, *args, timeout=timeout)
            if action != "orca-read":
                return actual
            ready = bool(actual["owner"]) and not (self.fault == "foreign-reader" and self.boot == 2)
            return {**actual, "package": "orca 51.2-1", "ready": ready,
                    "state": "active" if actual["pid"] else "disabled"}

    def drive(self, fault=None, restart=True):
        import vm_orca_persist
        import vm_orca_settings
        machine, results = self.Machine(fault), []

        def await_orca(agent, enabled, observations):
            return lane.wait_for_orca_state(agent, enabled, observations, timeout=0.05)

        def await_reaped(agent, identity):
            agent.await_reaped(identity)
        with tempfile.TemporaryDirectory() as out, \
                patch.object(vm_orca_settings, "SETTLE", 0), patch.object(vm_orca_settings, "POLL", 0), \
                patch.object(vm_orca_settings, "TIMEOUT", 0.05), patch.object(lane.time, "sleep"):
            gate = vm_orca_persist.OrcaPersist(out, lambda *row: results.append(row), machine,
                                               await_orca, await_reaped)
            gate.before(machine)
            if machine.poisoned:
                machine.poisoned = False  # the lane's new connection
                gate.recover(machine)
            if restart:
                machine.reboot()
                gate.after(machine)
            else:
                gate.recover(machine)
            gate.finish()
            gate.finish()
            report = json.loads((Path(out) / "orca-persist.json").read_text())
        self.assertEqual([row[0] for row in results], ["V-ORCA-PERSIST"])
        return results[0][1], results[0][2], machine, report

    def assert_off(self, machine):
        self.assertFalse(machine.enabled)
        self.assertEqual(machine.pid, 0)
        self.assertFalse(machine.settings)
        self.assertNotIn(("orca-on",), machine.log)

    def test_the_switch_survives_the_restart_and_the_new_session_starts_orca_by_itself(self):
        ok, detail, machine, report = self.drive()
        self.assertTrue(ok, detail)
        self.assertIn("boot-1 -> boot-2", detail)
        self.assertEqual((report["stored"]["boot_id"], report["restarted"]["boot_id"]), ("boot-1", "boot-2"))
        self.assertNotEqual(report["stored"]["reader"]["pid"], report["restarted"]["reader"]["pid"])
        after = machine.log[machine.log.index(("reboot",)) + 1:]
        self.assertFalse([entry for entry in after if entry[0] in ("key", "open", "orca-on")], after)
        self.assertEqual(after.count(("orca-reset",)), 1)
        self.assert_off(machine)

    def test_each_fault_fails_with_its_reason_and_leaves_the_reader_off(self):
        for fault, message in (("stray-orca", "screen reader is not off"),
                               ("dead-switch", "did not control"),
                               ("key-lost", "the key is not on"),
                               ("no-autostart", "did not control"),
                               ("foreign-reader", "did not control"),
                               ("same-boot", "boot ID did not change"),
                               ("hang-observe", "TimeoutError")):
            with self.subTest(fault=fault):
                ok, detail, machine, _ = self.drive(fault)
                self.assertFalse(ok)
                self.assertIn(message, detail)
                self.assert_off(machine)

    def test_a_reader_an_earlier_gate_left_on_is_reset_before_the_gate_starts(self):
        ok, detail, machine, _ = self.drive("already-on")
        self.assertTrue(ok, detail)
        self.assertLess(machine.log.index(("orca-reset",)), machine.log.index(("open",)))
        self.assert_off(machine)

    def test_a_reader_that_will_not_stop_fails_the_gate_without_raising(self):
        ok, detail, _, report = self.drive("off-keeps-reader")
        self.assertFalse(ok)
        self.assertIn("not turned off", detail)
        self.assertTrue(report["errors"])

    def test_a_restart_that_never_happens_turns_the_reader_off(self):
        ok, detail, machine, _ = self.drive(restart=False)
        self.assertFalse(ok)
        self.assertIn("never observed", detail)
        self.assert_off(machine)

    def test_the_lane_fails_it_unreached(self):
        source = Path(lane.__file__).read_text()
        self.assertRegex(source, r"from vm_orca_persist import GATE as ORCA_PERSIST_GATE\n\s+"
                                 r"results\.setdefault\(ORCA_PERSIST_GATE,")
